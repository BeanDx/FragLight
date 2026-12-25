// The track under a clip: which second of it the video starts on, so that the kills and the switches land on beats and
// the best of them on the drop. The game is never sped up between the switches. What can be moved: the start of the
// track, how long the time stands still on a kill, and a little how long a running switch takes.
use super::timing::Cut;
use super::FPS;
use crate::music::analysis::Analysis;
use crate::music::mix::{self, Spec};
use crate::music::{self, RATE, Track};
use clipforge_transition::{Clock, Span};
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Frames of the video a still picture may take
const STILL: (usize, usize) = (40, 84);
/// A running switch may take this much more or less time than the game does
const BEND: f64 = 0.15;
/// Off the beat by this costs 1, seconds
const MISS: f64 = 0.03;
/// Landing nowhere near a beat
const NOWHERE: f64 = 2.5;
/// Beats less sure than this aren't followed
const SURE: f32 = 0.25;
/// The track may begin this much later than the video, seconds
const WAIT: f64 = 2.0;
/// Closer to a beat than this nobody hears the difference, seconds
pub const HEARD: f64 = 0.035;

/// Something that is heard or seen in the video
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// second of the video
    pub at: f64,
    /// how far it is from its beat, seconds; None: the track has no beat there
    pub off: Option<f64>,
    /// false: a switch that isn't on a kill
    pub kill: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Beats {
    /// second of the track at the start of the video
    pub offset: f64,
    /// length of the video, seconds
    pub secs: f64,
    pub hits: Vec<Hit>,
    /// number of the hit on the drop
    pub drop: Option<usize>,
}

impl Beats {
    pub fn met(&self) -> usize {
        self.hits.iter().filter(|h| h.off.is_some_and(|o| o.abs() <= HEARD)).count()
    }
}

struct Grid<'a> {
    a: &'a Analysis,
    /// second and what landing on it costs
    at: Vec<(f64, f64)>,
}

impl<'a> Grid<'a> {
    fn new(a: &'a Analysis) -> Grid<'a> {
        let mut at = Vec::new();
        if a.confidence >= SURE {
            for (i, &t) in a.beats.iter().enumerate() {
                let hard = a.strength.get(i).copied().unwrap_or(0.5).clamp(0.0, 1.0) as f64;
                at.push((t, 0.25 * (1.0 - hard) + if a.bars.contains(&i) { 0.0 } else { 0.1 }));
                // between two beats is still in the rhythm
                if let Some(n) = a.beats.get(i + 1).filter(|n| *n - t < 1.5) {
                    at.push(((t + n) / 2.0, 0.75));
                }
            }
        }
        Grid { a, at }
    }

    fn near(&self, t: f64) -> Option<(f64, f64)> {
        let i = self.at.partition_point(|b| b.0 < t);
        let price = |b: &(f64, f64)| b.1 + ((t - b.0) / MISS).powi(2);
        self.at[i.saturating_sub(1)..(i + 1).min(self.at.len())].iter().map(|b| (price(b), b.0)).min_by(|a, b| a.0.total_cmp(&b.0))
    }

    fn cost(&self, t: f64) -> f64 {
        self.near(t).map_or(NOWHERE, |b| b.0.min(NOWHERE))
    }

    /// How loud the track is from a second on, next to its loudest part: 0..1
    fn loud(&self, from: f64, secs: f64) -> f64 {
        let i = |t: f64| ((t.max(0.0) * 10.0) as usize).min(self.a.curve.len());
        let part = &self.a.curve[i(from)..i(from + secs).max(i(from))];
        let mean = part.iter().map(|v| *v as f64).sum::<f64>() / part.len().max(1) as f64;
        if part.is_empty() { 0.0 } else { ((mean - self.a.loudness as f64 + 18.0) / 20.0).clamp(0.0, 1.0) }
    }
}

fn clock(spans: &[Span]) -> Clock {
    Clock::new(spans)
}

/// Lengths a switch may have
fn range(s: &Span) -> (usize, usize) {
    if s.stop { return STILL; }
    let r = s.rec as f64;
    ((r * (1.0 - BEND)).ceil() as usize, (r * (1.0 + BEND)).floor() as usize)
}

/// Everything that should be on a beat, recorded frames and weight: the kills (1.0), and switches that aren't on one
fn marks(kills: &[f64], cut: &Cut) -> Vec<(f64, f64)> {
    let mut v: Vec<(f64, f64)> = kills.iter().map(|k| (*k, 1.0)).collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v.dedup_by(|a, b| a.0 - b.0 < 3.0);
    for s in &cut.switches {
        let at = s.span.start as f64;
        if v.iter().all(|m| (m.0 - at).abs() > 4.0) { v.push((at, 0.6)); }
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v
}

/// Finds the start of the track and changes the lengths of the switches in `cut`. `kills` and `frames` are recorded ones
pub fn fit(a: &Analysis, kills: &[f64], frames: usize, cut: &mut Cut) -> Beats {
    let fps = FPS as f64;
    let g = Grid::new(a);
    let marks = marks(kills, cut);
    let natural: Vec<Span> = cut.switches.iter().map(|s| s.span).collect();
    let secs = |s: &[Span]| (frames as f64 + s.iter().map(|s| s.len as f64 - s.rec as f64).sum::<f64>()) / fps;
    let video = |s: &[Span], k: f64| clock(s).video(k as f32) as f64 / fps;
    // the first change of the picture, or the first kill
    let main = cut.switches.first().map(|s| s.span.start as f64).or(cut.split.as_ref().and_then(|s| s.turns.first()).map(|t| t.at as f64));
    let main = main.and_then(|m| marks.iter().position(|k| (k.0 - m).abs() <= 4.0)).unwrap_or(0);

    // the switches one after another: each takes as long as the next marks need to land well
    let lay = |offset: f64| -> (f64, Vec<Span>) {
        let mut spans = natural.clone();
        for i in 0..spans.len() {
            let own = spans[i];
            let end = spans.get(i + 1).map_or(f64::MAX, |s| s.start as f64 + 4.0);
            let next: Vec<&(f64, f64)> = marks.iter().filter(|m| m.0 > own.start as f64 + 0.5 && m.0 <= end).collect();
            if next.is_empty() { continue; }
            let (from, to) = range(&own);
            let best = (from..=to).map(|len| {
                let mut s = spans[..=i].to_vec();
                s[i].len = len;
                let c = clock(&s);
                let landing: f64 = next.iter().map(|m| m.1 * g.cost(offset + c.video(m.0 as f32) as f64 / fps)).sum();
                (landing + 0.4 * (len as f64 / own.len as f64 - 1.0).abs(), len)
            });
            spans[i].len = best.min_by(|a, b| a.0.total_cmp(&b.0)).map_or(own.len, |b| b.1);
        }
        let c = clock(&spans);
        let mut sum: f64 = marks.iter().map(|m| m.1 * g.cost(offset + c.video(m.0 as f32) as f64 / fps)).sum();
        let len = secs(&spans);
        // a drop under a kill, best of all under the first change
        let on_drop = |i: usize, d: f64| (offset + c.video(marks[i].0 as f32) as f64 / fps - d).abs() <= HEARD;
        let bonus = |(n, d): (usize, &f64)| (0..marks.len()).filter(|i| on_drop(*i, *d)).map(|i| (if i == main { 2.5 } else { 1.4 }) - 0.3 * n.min(3) as f64).fold(0.0, f64::max);
        sum -= a.drops.iter().enumerate().map(bonus).fold(0.0, f64::max);
        // the kills belong to a loud part, and the track should last to the end
        let first = marks.first().map_or(0.0, |m| c.video(m.0 as f32) as f64 / fps);
        sum -= 1.2 * g.loud(offset + first, len - first);
        sum += 0.5 * (offset + len - a.secs).max(0.0) + 0.2 * (-offset).max(0.0);
        (sum, spans)
    };

    // every mark up to the first switch goes on every beat once; the rest follows from the lengths
    let still = natural.first().map_or(f64::MAX, |s| s.start as f64 + 0.5);
    let pins: Vec<f64> = marks.iter().filter(|m| m.0 <= still).map(|m| video(&natural, m.0)).collect();
    let latest = (a.secs - secs(&natural)).max(0.0);
    let mut offsets: Vec<f64> = pins.iter().flat_map(|p| g.at.iter().map(|b| b.0).chain(a.drops.iter().copied()).map(move |b| b - p)).collect();
    offsets.retain(|o| *o >= -WAIT && *o <= latest + 0.01);
    if offsets.is_empty() {
        // no beats to follow: the loudest place there is
        offsets = (0..=(latest * 2.0) as usize).map(|i| i as f64 / 2.0).collect();
        offsets.extend(a.drops.iter().map(|d| d - video(&natural, marks.first().map_or(0.0, |m| m.0))).filter(|o| *o >= 0.0));
    }
    offsets.sort_by(f64::total_cmp);
    offsets.dedup_by(|a, b| *a - *b < 0.002);
    let best = offsets.iter().map(|o| (lay(*o), *o)).min_by(|a, b| a.0.0.total_cmp(&b.0.0));
    let ((_, spans), offset) = best.unwrap_or(((0.0, natural.clone()), 0.0));
    for (s, new) in cut.switches.iter_mut().zip(&spans) {
        s.span.len = new.len;
    }
    let hit = |m: &(f64, f64)| {
        let at = video(&spans, m.0);
        Hit { at, off: g.near(offset + at).map(|b| offset + at - b.1), kill: m.1 >= 1.0 }
    };
    let hits: Vec<Hit> = marks.iter().map(hit).collect();
    let drop = a.drops.iter().find_map(|d| hits.iter().position(|h| (offset + h.at - d).abs() <= HEARD));
    Beats { offset, secs: secs(&spans), hits, drop }
}

/// The picked track, ready to be fitted
pub struct Song {
    pub pcm: Vec<i16>,
    pub rhythm: Analysis,
}

/// Gets the sound of a track and its beats; an error is a text for the player
pub fn song(t: &Track, ffmpeg: &Path, stop: &AtomicBool) -> Result<Song, String> {
    let get = || {
        let a = music::load::audio(t, ffmpeg, &|_| {}, stop)?;
        let pcm = music::load::decode(ffmpeg, &a.path)?;
        let rhythm = music::load::rhythm(&a.path, &pcm);
        Ok(Song { pcm, rhythm })
    };
    get().map_err(|e: music::Fail| t!("The track \"{name}\" isn't ready: {why} Or remove it on the CS:GO tab.", name = t.title, why = e.text()))
}

/// The track for the whole video: it makes room for the kills, and less for the other shots of the player. Both in
/// seconds of the video
pub fn sound(pcm: &[i16], a: &Analysis, b: &Beats, kills: &[f64], shots: &[f64], volume: f32) -> Vec<i16> {
    let plain = shots.iter().filter(|t| kills.iter().all(|k| (k - **t).abs() > 0.08)).map(|t| mix::Shot { at: *t, weight: 0.4 });
    let mut all: Vec<mix::Shot> = kills.iter().map(|t| mix::Shot { at: *t, weight: 1.0 }).chain(plain).collect();
    all.sort_by(|a, b| a.at.total_cmp(&b.at));
    mix::mix(&Spec { track: pcm, loudness: a.loudness, offset: b.offset, secs: b.secs, shots: &all, volume, fade_in: 0.05, fade_out: 1.2 })
}

/// The player's shots in the exported moment, recorded frames
pub fn shots(data: &Path, fps: f64) -> Vec<f64> {
    let read = |f: &str| fs::read_to_string(data.join(f)).unwrap_or_default();
    let pov = read("players.txt").lines().position(|l| l.split('\t').nth(3) == Some("1")).unwrap_or(usize::MAX).to_string();
    let shot = |l: &str| {
        let v: Vec<&str> = l.split('\t').collect();
        (v.len() > 2 && v[1] == "shot" && v[2] == pov).then(|| v[0].parse::<f64>().ok()).flatten()
    };
    read("events.txt").lines().filter_map(shot).filter(|t| *t >= 0.0).map(|t| t * fps / crate::demo::TICKRATE).collect()
}

/// Writes the track for the whole video to `to`. `kills`, `shots` and `cut` in recorded frames at `fps`
pub fn write(to: &Path, song: &Song, b: &Beats, cut: &Cut, (kills, shots, fps): (&[f64], &[f64], u32), volume: f32) -> Result<(), String> {
    let c = clock(&cut.switches.iter().map(|s| s.span).collect::<Vec<_>>());
    let video = |v: &[f64]| v.iter().map(|k| c.video(*k as f32) as f64 / fps as f64).collect::<Vec<_>>();
    let pcm = sound(&song.pcm, &song.rhythm, b, &video(kills), &video(shots), volume);
    mix::write_wav(to, &pcm).map_err(|e| format!("{}: {e}", to.display()))
}

/// What the clip will sound like, without the games: the track with a shot on every kill. `kills` in frames of the
/// clip, which is taken to be `frames` long
pub fn preview(pcm: &[i16], a: &Analysis, kills: &[f64], frames: usize, cut: &mut Cut, volume: f32) -> (Vec<i16>, Beats) {
    let b = fit(a, kills, frames, cut);
    let c = clock(&cut.switches.iter().map(|s| s.span).collect::<Vec<_>>());
    let at: Vec<f64> = kills.iter().map(|k| c.video(*k as f32) as f64 / FPS as f64).collect();
    let mut out = sound(pcm, a, &b, &at, &[], volume);
    let shot = mix::shot();
    for t in &at {
        mix::add(&mut out, &shot, (t * RATE as f64).round() as i64, 0.6);
    }
    (out, b)
}

#[cfg(test)]
mod tests {
    use super::super::Play;
    use super::super::timing::{self, Moment, Wish};
    use super::*;

    fn plan(kills: &[f64], frames: usize, w: &Wish) -> Option<Cut> {
        timing::plan(&[Moment { kills: kills.to_vec(), frames }], w).map(|mut v| v.remove(0))
    }

    /// A steady track with bars of four and a drop
    fn track(bpm: f64, secs: f64, drop: f64) -> Analysis {
        let step = 60.0 / bpm;
        let beats: Vec<f64> = (0..(secs / step) as usize).map(|i| 0.2 + i as f64 * step).collect();
        let near = beats.iter().copied().min_by(|a, b| (a - drop).abs().total_cmp(&(b - drop).abs())).unwrap();
        Analysis {
            secs,
            strength: vec![0.7; beats.len()],
            bars: (0..beats.len()).step_by(4).collect(),
            bpm,
            confidence: 0.9,
            loudness: -12.0,
            curve: (0..(secs * 10.0) as usize).map(|i| if (i as f64) < drop * 10.0 { -24.0 } else { -11.0 }).collect(),
            drops: vec![near],
            beats,
            ..Default::default()
        }
    }

    fn wish(play: Play, freeze: bool) -> Wish {
        Wish { play, freeze, seed: 7, ..Default::default() }
    }

    #[test]
    fn every_kill_lands_on_a_beat_when_time_may_stop() {
        for bpm in [82.0, 100.0, 128.0, 143.0, 174.0] {
            let a = track(bpm, 180.0, 61.0);
            let k = [360.0, 431.3, 555.0, 602.2, 790.0];
            let mut c = plan(&k, 1000, &wish(Play::Every, true)).unwrap();
            let b = fit(&a, &k, 1000, &mut c);
            assert_eq!(b.met(), 5, "{bpm}: {b:?}");
            assert_eq!(b.drop, Some(0), "{bpm}: {b:?}");
            assert!(c.switches.iter().all(|s| s.span.stop && (40..=84).contains(&s.span.len)));
            let longer: usize = c.switches.iter().map(|s| s.span.len - s.span.rec).sum();
            assert!((b.secs - (1000 + longer) as f64 / 60.0).abs() < 1e-6);
        }
    }

    #[test]
    fn running_switches_bend_a_little() {
        let k = [360.0, 446.25, 540.0, 660.0];
        let mut met = 0;
        for bpm in [82.0, 100.0, 128.0, 143.0, 174.0] {
            let mut c = plan(&k, 870, &wish(Play::Every, false)).unwrap();
            let rec: Vec<usize> = c.switches.iter().map(|s| s.span.rec).collect();
            let b = fit(&track(bpm, 180.0, 61.0), &k, 870, &mut c);
            for (s, rec) in c.switches.iter().zip(rec) {
                assert_eq!(s.span.rec, rec);
                assert!((s.span.len as f64 / rec as f64 - 1.0).abs() <= 0.15, "{:?}", s.span);
            }
            assert!(b.met() >= 3, "{bpm}: {b:?}");
            met += b.met();
        }
        assert!(met >= 18, "{met} of 20");
    }

    #[test]
    fn nothing_to_move_but_the_track() {
        let a = track(120.0, 180.0, 61.0);
        let k = [360.0, 420.0, 495.0];
        let mut c = plan(&k, 710, &wish(Play::Split, false)).unwrap();
        let before = c.clone();
        let b = fit(&a, &k, 710, &mut c);
        assert_eq!(c, before);
        assert_eq!((b.met(), b.drop), (3, Some(0)), "{b:?}");
        // a single kill, two with one shot, and a switch that ends before the shot
        for k in [&[360.0][..], &[360.0, 360.0]] {
            let mut c = plan(k, 570, &wish(Play::One, false)).unwrap();
            let b = fit(&a, k, 570, &mut c);
            assert_eq!((b.met(), b.hits.len()), (2, 2), "{b:?}");
        }
        // CS:GO only: no plan at all
        assert_eq!(fit(&a, &[360.0], 570, &mut Cut::default()).drop, Some(0));
    }

    #[test]
    fn odd_tracks() {
        let k = [360.0, 500.0];
        let new = || plan(&k, 710, &wish(Play::Every, true)).unwrap();
        // no beats: the switches stay as they were
        let a = Analysis { secs: 60.0, loudness: -12.0, curve: vec![-12.0; 600], ..Default::default() };
        let (mut c, before) = (new(), new());
        let b = fit(&a, &k, 710, &mut c);
        assert!(b.met() == 0 && b.offset >= 0.0);
        assert_eq!(c.switches.len(), before.switches.len());
        // shorter than the clip, and empty
        let b = fit(&track(120.0, 9.0, 4.0), &k, 710, &mut new());
        assert!((-WAIT..1.0).contains(&b.offset), "{b:?}");
        assert!(fit(&Analysis::default(), &k, 710, &mut new()).offset.is_finite());
    }

    #[test]
    fn room_for_the_shots() {
        let a = track(120.0, 60.0, 20.0);
        let pcm: Vec<i16> = (0..60 * 48000).flat_map(|i| [((i as f32 * 0.03).sin() * 9000.0) as i16; 2]).collect();
        let k = [360.0, 500.0];
        let mut c = plan(&k, 710, &wish(Play::Every, true)).unwrap();
        let (sound, b) = preview(&pcm, &a, &k, 710, &mut c, 0.7);
        assert_eq!(sound.len(), (b.secs * 48000.0).round() as usize * 2);
        let quiet = super::sound(&pcm, &a, &b, &[b.hits[0].at], &[], 0.7);
        let level = |t: f64| { let i = (t * 48000.0) as usize * 2; quiet[i..i + 4800].iter().map(|v| (*v as f64).powi(2)).sum::<f64>().sqrt() };
        assert!(level(b.hits[0].at + 0.02) < 0.7 * level(b.hits[0].at - 0.5));
    }

    /// Tracks this PC knows already: BEATS=<folder with the analysis files>, only read
    #[test]
    #[ignore]
    fn real_tracks() {
        let k = [360.0, 510.94, 667.5, 1050.0];
        for f in fs::read_dir(std::env::var("BEATS").unwrap()).unwrap().flatten() {
            let a: Analysis = serde_json::from_slice(&fs::read(f.path()).unwrap()).unwrap();
            for (play, freeze) in [(Play::Every, true), (Play::Every, false), (Play::One, false), (Play::Split, false)] {
                let mut c = plan(&k, 1260, &wish(play, freeze)).unwrap();
                let t = std::time::Instant::now();
                let b = fit(&a, &k, 1260, &mut c);
                println!("{:4.0} bpm {:.2} {play:?} freeze {freeze}: {} of {} drop {:?} from {:6.1} of {:5.1} lengths {:?} {:.0} ms", a.bpm, a.confidence, b.met(), b.hits.len(), b.drop, b.offset, a.secs, c.switches.iter().map(|s| (s.span.rec, s.span.len)).collect::<Vec<_>>(), t.elapsed().as_secs_f64() * 1e3);
            }
        }
    }
}
