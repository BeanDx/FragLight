//! From a picked track to everything the Sound step plays: audio, lyrics, rhythm, and the listening preview
use super::analysis::{self, Analysis};
use super::fit::{self, Fit};
use super::lyrics::{self, Found};
use super::mix::{self, Shot, Spec};
use super::{Audio, Fail, From, RATE, Step, Track, catalog, dir, library, youtube};
use crate::rec::render::Video;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Comes in this order, except that the lyrics may arrive at any moment after the audio
#[derive(Debug, Clone)]
pub enum Ev {
    Step(Step),
    Audio(Result<Audio, Fail>),
    Lyrics(Result<Found, Fail>),
    /// the whole track, 48 kHz stereo
    Pcm(Result<Arc<Vec<i16>>, Fail>),
    Rhythm(Arc<Analysis>),
}

/// Songs by name: the catalog first, YouTube for what it doesn't know (or can't be asked about)
pub fn search_youtube(query: &str, on: &dyn Fn(Step), stop: &AtomicBool) -> Result<Vec<Track>, Fail> {
    let list = youtube::search(query, 10, on, stop)?;
    Ok(list
        .into_iter()
        .filter(|v| v.secs > 20.0 && v.secs < 1200.0)
        .map(|v| {
            let (artist, title) = catalog::split_name(&v.title, &v.channel);
            Track { artist, title, secs: v.secs, youtube: Some(v.id), ..Track::default() }
        })
        .collect())
}

/// A file picked by hand
pub fn from_file(ff: &Path, path: PathBuf) -> Result<Track, Fail> {
    let i = tags(ff, &path)?;
    Ok(Track { artist: i.artist, title: i.title, secs: i.duration, file: Some(path), ..Track::default() })
}

fn tags(ff: &Path, path: &Path) -> Result<crate::rec::music::TrackInfo, Fail> {
    crate::rec::music::info_with(ff, &path.to_string_lossy()).map_err(Fail::Other).and_then(|i| if i.duration > 1.0 { Ok(i) } else { Err(Fail::Other(t!("this file has no sound").into())) })
}

pub fn audio(track: &Track, ff: &Path, on: &dyn Fn(Step), stop: &AtomicBool) -> Result<Audio, Fail> {
    if let Some(p) = &track.file {
        let i = tags(ff, p)?;
        return Ok(Audio { path: p.clone(), secs: i.duration, from: From::Pc, name: p.file_name().unwrap_or_default().to_string_lossy().into_owned() });
    }
    if track.youtube.is_none() {
        on(Step::Pc);
        if let Some(a) = library::find(&library::index(ff, &[], stop), track) {
            return Ok(a);
        }
    }
    if stop.load(Ordering::Relaxed) {
        return Err(Fail::Stopped);
    }
    youtube::fetch(track, ff, on, stop)
}

/// Does everything one after another, call it in the background
pub fn load(track: &Track, ff: &Path, stop: &Arc<AtomicBool>, on: &(dyn Fn(Ev) + Sync)) {
    let res = audio(track, ff, &|s| on(Ev::Step(s)), stop);
    on(Ev::Audio(res.clone()));
    let Ok(a) = res else { return };
    std::thread::scope(|sc| {
        sc.spawn(|| on(Ev::Lyrics(lyrics::find(track, a.secs, &|| !stop.load(Ordering::Relaxed)))));
        let pcm = decode(ff, &a.path).map(Arc::new);
        on(Ev::Pcm(pcm.clone()));
        if let Ok(pcm) = pcm {
            if !stop.load(Ordering::Relaxed) {
                on(Ev::Rhythm(Arc::new(rhythm(&a.path, &pcm))));
            }
        }
    });
}

/// The whole track in memory, 48 kHz stereo
pub fn decode(ff: &Path, path: &Path) -> Result<Vec<i16>, Fail> {
    let mut cmd = Command::new(ff);
    cmd.args(["-v", "error", "-nostdin", "-i"]).arg(path).args(["-map", "0:a:0", "-ac", "2", "-ar", &RATE.to_string(), "-f", "s16le", "-"]);
    crate::util::no_window(&mut cmd);
    let out = cmd.output().map_err(|e| Fail::Other(format!("ffmpeg: {e}")))?;
    let pcm: Vec<i16> = out.stdout.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
    if pcm.len() < RATE as usize / 5 {
        let why = String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or_default().trim().to_string();
        return Err(Fail::Other(if why.is_empty() { t!("this file has no sound").into() } else { why }));
    }
    Ok(pcm)
}

/// Beats, sections and drops of a file, worked out once and kept
pub fn rhythm(path: &Path, pcm: &[i16]) -> Analysis {
    let meta = fs::metadata(path).ok();
    let id = format!("{}|{}|{:?}", path.to_string_lossy().to_lowercase(), meta.as_ref().map_or(0, |m| m.len()), meta.and_then(|m| m.modified().ok()));
    let h = id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    let file = dir().join("rhythm").join(format!("{h:016x}.json"));
    if let Some(a) = fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Analysis>(&b).ok()).filter(|a| a.version == analysis::VERSION) {
        return a;
    }
    let (mono, rate) = half(pcm);
    let a = analysis::analyze(&mono, rate);
    if let Ok(b) = serde_json::to_vec(&a) {
        catalog::save(&file, &b);
    }
    a
}

/// Mono at 24 kHz: beats need no more, and it's twice as quick. Averages of neighbours are enough of a filter here.
/// 3 dB over the plain average, so that the loudness comes out as for both channels together
fn half(pcm: &[i16]) -> (Vec<f32>, u32) {
    let k = std::f32::consts::SQRT_2 / (4.0 * 32768.0);
    (pcm.chunks_exact(4).map(|c| c.iter().map(|v| *v as f32).sum::<f32>() * k).collect(), RATE / 2)
}

/// The track under one video with a shot at every kill
#[derive(Debug, Clone)]
pub struct Preview {
    pub pcm: Arc<Vec<i16>>,
    pub fit: Fit,
}

/// Sound of the finished video without the game: what the render will put under it, plus the shots
pub fn preview(ff: &Path, track: &[i16], a: &Analysis, v: &Video, volume: f32) -> Preview {
    let f = fit::fit(a, &v.timeline);
    let mut pcm = music(track, a, v, &f, volume);
    let sound = shot_sound(ff);
    let top = v.timeline.kills.iter().map(|k| k.weight).fold(0.0, f32::max);
    for (p, k) in f.kills.iter().zip(&v.timeline.kills) {
        mix::add(&mut pcm, &sound, (p.at * RATE as f64).round() as i64, if k.weight >= top { 0.75 } else { 0.55 });
    }
    Preview { pcm: Arc::new(pcm), fit: f }
}

/// The track for a whole video as one sound, the same samples for listening and for the render
pub fn music(track: &[i16], a: &Analysis, v: &Video, f: &Fit, volume: f32) -> Vec<i16> {
    let kills = f.kills.iter().map(|k| Shot { at: k.at, weight: 1.0 });
    // shots next to a kill are part of it
    let shots = v.shots.iter().map(|&t| fit::map(&f.speed, t)).filter(|t| f.kills.iter().all(|k| (k.at - t).abs() > 0.08)).map(|at| Shot { at, weight: 0.4 });
    let mut all: Vec<Shot> = kills.chain(shots).collect();
    all.sort_by(|a, b| a.at.total_cmp(&b.at));
    mix::mix(&Spec { track, loudness: a.loudness, offset: f.offset, secs: f.secs, shots: &all, volume, fade_in: 0.05, fade_out: 1.2 })
}

/// A shot from the player's own CS2 when the 3D preview has already taken the sounds out, otherwise ours.
/// Trimmed to its attack, so that it is heard exactly on the kill
fn shot_sound(ff: &Path) -> Vec<i16> {
    let dir = crate::util::data_dir().join("sounds3d/sounds/weapons/ak47");
    let real = ["ak47_01.wav", "ak47_01.mp3"].iter().map(|n| dir.join(n)).find(|p| p.is_file()).and_then(|p| decode(ff, &p).ok());
    let Some(pcm) = real else { return mix::shot() };
    let top = pcm.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
    let at = pcm.iter().position(|v| v.unsigned_abs() > top / 4).unwrap_or(0) / 2 * 2;
    pcm[at..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::super::fit::{Kill, Timeline};
    use super::*;

    /// Even noise, the same on every run
    struct Rnd(u32);
    impl Rnd {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / 8_388_608.0 - 1.0
        }
        fn upto(&mut self, n: f64) -> f64 {
            (self.next() as f64 + 1.0) * 0.5 * n
        }
    }

    /// A made-up track: beats with a tempo of its own at every second. Until quiet there's only a soft pad.
    /// Returns the samples and the true beats
    fn song(secs: f64, bpm: impl Fn(f64) -> f64, quiet: f64) -> (Vec<i16>, Vec<f64>) {
        let n = (secs * RATE as f64) as usize;
        let (mut x, mut r) = (vec![0.0f32; n], Rnd(7));
        let mut beats = Vec::new();
        let mut t = 0.3;
        while t < secs {
            beats.push(t);
            t += 60.0 / bpm(t);
        }
        for (i, v) in x.iter_mut().enumerate() {
            let t = i as f32 / RATE as f32;
            *v += 0.04 * (t * 220.0 * std::f32::consts::TAU).sin() + 0.03 * (t * 277.0 * std::f32::consts::TAU).sin() + 0.004 * r.next();
        }
        let mut put = |at: f64, len: f64, f: &mut dyn FnMut(f32) -> f32| {
            let from = (at * RATE as f64) as usize;
            for i in 0..(len * RATE as f64) as usize {
                if let Some(v) = x.get_mut(from + i) {
                    *v += f(i as f32 / RATE as f32);
                }
            }
        };
        for (k, &b) in beats.iter().enumerate().filter(|b| *b.1 >= quiet - 0.01) {
            put(b, 0.18, &mut |t| 0.6 * (-t * 22.0).exp() * ((55.0 * t + 6.0 * (1.0 - (-t * 30.0).exp())) * std::f32::consts::TAU).sin());
            if k % 2 == 1 {
                put(b, 0.12, &mut |t| 0.25 * (-t * 30.0).exp() * r.next());
            }
            let half = b + 30.0 / bpm(b);
            put(half, 0.04, &mut |t| 0.12 * (-t * 90.0).exp() * r.next());
            put(b, 30.0 / bpm(b), &mut |t| 0.12 * (t * 55.0 * std::f32::consts::TAU).sin());
        }
        (x.iter().flat_map(|v| [(v.clamp(-1.0, 1.0) * 30000.0) as i16; 2]).collect(), beats)
    }

    /// Seconds to the nearest true beat, or to its half or quarter when the kill was meant for one
    fn off(beats: &[f64], t: f64, div: u8) -> f64 {
        let n = div.max(1) as usize;
        beats.windows(2).flat_map(|w| (0..n).map(move |i| w[0] + (w[1] - w[0]) * i as f64 / n as f64)).map(|b| (b - t).abs()).fold(f64::MAX, f64::min)
    }

    /// From the samples to the kills, against the true beats and not the found ones
    #[test]
    fn kills_land_on_real_beats() {
        let cases: [(&str, Box<dyn Fn(f64) -> f64>, f64); 5] = [
            ("steady 128", Box::new(|_| 128.0), 0.0),
            ("steady 90", Box::new(|_| 90.0), 0.0),
            ("drift 120 to 130", Box::new(|t| 120.0 + t / 9.0), 0.0),
            ("wobble 140 +-2%", Box::new(|t| 140.0 * (1.0 + 0.02 * (t / 6.0).sin())), 0.0),
            // the 45th beat, a bar start, as drops are
            ("quiet 21 s, then the drop", Box::new(|_| 128.0), 0.3 + 44.0 * 60.0 / 128.0),
        ];
        for (name, bpm, quiet) in cases {
            let (pcm, beats) = song(90.0, bpm, quiet);
            let a = analysis::analyze(&half(&pcm).0, RATE / 2);
            let drop = beats.iter().copied().find(|b| *b >= quiet - 0.01).unwrap_or(0.0);
            let mut r = Rnd(99);
            let (mut errs, mut best, mut whole) = (Vec::new(), Vec::new(), 0);
            for _ in 0..20 {
                let (mut kills, mut t) = (Vec::new(), 2.0 + r.upto(2.0));
                for i in 0..5 {
                    kills.push(Kill { at: t, weight: if i == 4 { 2.5 } else { 1.0 } });
                    t += 0.9 + r.upto(3.0);
                }
                let f = fit::fit(&a, &Timeline { secs: t + 1.0, kills, ..Timeline::default() });
                errs.extend(f.kills.iter().map(|k| off(&beats, f.offset + k.at, k.div) * 1000.0));
                whole += f.kills.iter().filter(|k| k.div == 1).count();
                if let Some(k) = f.kills.last() {
                    best.push(((f.offset + k.at - drop) * 1000.0).abs());
                }
                assert!(f.speed.iter().all(|s| (0.79..1.26).contains(&s.2)), "{:?}", f.speed);
            }
            errs.sort_by(f64::total_cmp);
            best.sort_by(f64::total_cmp);
            let at = |v: &[f64], q: f64| v[((v.len() - 1) as f64 * q) as usize];
            println!("{name}: found {:.1} BPM, kill to true beat: median {:.1} ms, 95% {:.1}, worst {:.1}; {whole} of {} on whole beats", a.bpm, at(&errs, 0.5), at(&errs, 0.95), at(&errs, 1.0), errs.len());
            assert!(at(&errs, 0.5) < 15.0 && at(&errs, 0.95) < 60.0, "{name}: {errs:?}");
            if quiet > 0.0 {
                println!("{name}: best kill to the drop: median {:.1} ms, worst {:.1}", at(&best, 0.5), at(&best, 1.0));
                assert!(at(&best, 0.9) < 40.0, "{best:?}");
            }
        }
    }

    // Names, one a line, through everything a player's search does: the first line of the list, its audio, lyrics, beats.
    // MUSIC_NAMES=<file> CLIPFORGE_DATA=<empty folder> cargo test --release -p clipforge-core --lib real_names -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_names() {
        use std::time::Instant;
        let names = fs::read_to_string(std::env::var("MUSIC_NAMES").unwrap()).unwrap();
        let ff = PathBuf::from(std::env::var("MUSIC_FFMPEG").unwrap());
        let stop: Arc<AtomicBool> = Arc::default();
        for q in names.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let t0 = Instant::now();
            let found = catalog::search(q, &|| true);
            let (list, src) = match found {
                Ok(l) if !l.is_empty() => (l, "catalog"),
                e => match search_youtube(q, &|_| {}, &stop) {
                    Ok(l) => (l, "youtube"),
                    Err(y) => {
                        println!("{q}\tNOT FOUND\t{:?}\t{y:?}", e.err());
                        continue;
                    }
                },
            };
            let Some(t) = list.first() else {
                println!("{q}\tNOT FOUND");
                continue;
            };
            let t1 = t0.elapsed().as_secs_f64();
            let out = std::sync::Mutex::new((String::from("-"), String::from("-"), String::from("-"), 0.0));
            load(t, &ff, &stop, &|e| {
                let mut o = out.lock().unwrap();
                match e {
                    Ev::Audio(Ok(a)) => {
                        o.0 = format!("{:?} {:.1} s \"{}\"", a.from, a.secs, a.name);
                        o.3 = t0.elapsed().as_secs_f64();
                    }
                    Ev::Audio(Err(e)) => o.0 = format!("NO AUDIO {e:?}"),
                    Ev::Lyrics(Ok(Found::Yes(l))) => o.1 = format!("LYRICS {} lines, gap {:+.1} s, {} agree, {:.2} s apart", l.lines.len(), l.gap, l.votes, l.spread),
                    Ev::Lyrics(e) => o.1 = format!("NO LYRICS {e:?}"),
                    Ev::Rhythm(a) => o.2 = format!("{:.0} BPM, conf {:.2}, drops {:?}", a.bpm, a.confidence, a.drops.iter().map(|d| (d * 10.0).round() / 10.0).collect::<Vec<_>>()),
                    _ => {}
                }
            });
            let o = out.lock().unwrap();
            println!("{q}\t{src}: {} - {} ({:.0} s)\t{}\t{}\t{}\tsearch {t1:.1} s, audio {:.1} s", t.artist, t.title, t.secs, o.0, o.1, o.2, o.3);
        }
    }
}
