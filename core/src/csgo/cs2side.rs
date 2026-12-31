// The CS2 half: records the moment with HLAE from the player's own view.
//
// Out folder (Shot.dir/cs2), files are named by the frame of the clip, 00000.png and on:
//   hud/        finished frames where CS2 is seen (Shot::seen): sharp in the switches (Shot::sharp), motion
//               blurred (Shot.blur) everywhere else
//   color/      the same without the HUD, hudlayer/ the HUD for ordinary alpha blending,
//   hudlinear/  the HUD as the game blends it (rgb + how much of the scene is seen, in linear light),
//   depth/      16-bit logarithmic distance: these four for the frames of Shot::layered, sharp
//   clean/      only for Play::Split, instead of hud/ and color/: every frame of the clip without the HUD,
//               motion blurred; hudlayer/ and hudlinear/ then have every frame too
//   cam.csv     camera of every frame of the clip, audio.wav the sound of the whole clip, meta.json
//
// The demo is played twice: for the pictures, and for the sound, which has to come in one piece. The pictures
// come in one go because the game shows some effects (the red of a hit) only the first time it plays a moment.
// For Play::Split the game draws no HUD the first time, it is recorded along with the sound.
// HLAE can't change the streams or the frame rate inside a recording, so there are several, back to back.
// The game starts once for every demo and stays open for all of its moments.
use std::collections::HashMap;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use serde::Deserialize;

use super::{FPS, Play, Shot, Step, VIEWMODEL, stopped};
use game::{Game, nap};
use pic::UNIT;

#[path = "cs2_crosshair.rs"]
mod crosshair;
#[path = "cs2_game.rs"]
mod game;
#[path = "cs2_pic.rs"]
mod pic;

pub use game::recover;

const TICK: f64 = crate::demo::TICKRATE;
/// The recording starts this many ticks before the clip. A multiple of 16 ticks is a whole number of frames
/// (15), so the frames fall exactly on the clip's own
const PRE: i64 = 16;
/// Recorded frames in a 60th of a second where the motion blur is made: as many as the speed of the picture needs.
/// They cost most of the time of a recording. UNIT over any of them must not be a multiple of 3: ticks are, and a
/// recording with another rate would never find a place to begin
const RATES: [usize; 2] = [6, 12];
/// Longest way of the picture between two of them, as a part of its width: where the player walks along something, longer
/// steps show as stripes, and on a turn, where they are filled in, see `pic::fill`
const WALK: f64 = 2.6 / 1440.0;
const TURN: f64 = 8.0 / 1440.0;
/// The same while the layers are recorded too, which is several times slower
const LAYER_RATE: usize = 6;
/// The demo shows players this many ticks late
const LAG: f64 = 2.0;
/// The player's HUD needs this long after a jump in the demo to lose the spectator parts
const LEAD: i64 = 180;
/// The game sometimes lets go of the player, mostly around the start of a round: it is told again after so many ticks
const HOLD: i64 = 16;
/// Farther from the player's eyes in the demo than this, the camera is somewhere else. Stairs, landings and the
/// late picture make less
const AWAY: f64 = 48.0;
/// Recordings of the same part before it is given up
const TRIES: usize = 3;

/// What scripts/csgo.cjs found out for this side
#[derive(Deserialize)]
struct Info {
    slot: usize,
    /// game time minus demo time, seconds
    offset: f64,
    kills: Vec<serde_json::Value>,
    /// tick at which the match is over, if the clip gets there
    #[serde(default)]
    over: Option<i64>,
    /// code of the player's crosshair, or empty
    #[serde(default)]
    crosshair: String,
}

impl Info {
    fn read(s: &Shot) -> Result<Info, String> {
        let text = fs::read_to_string(s.dir.join("data").join("cs2.json")).map_err(|e| format!("cs2.json: {e}"))?;
        serde_json::from_str(&text).map_err(|e| format!("cs2.json: {e}"))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Off,
    Png,
    /// raw frames to the blur
    Raw,
}

/// A recording that starts at a tick; the one before it ends there
struct Take {
    at: i64,
    name: String,
    screen: Screen,
    /// streams besides the screen
    layers: &'static [&'static str],
    /// recorded frames per video frame
    mult: usize,
}

/// Scene without the HUD, HUD on black and white, depth. HLAE takes only letters and digits here
const LAYERS: [&str; 4] = ["cgclean", "cgblack", "cgwhite", "cgdepth"];
const HUD: [&str; 2] = [LAYERS[1], LAYERS[2]];

/// The running game with our settings in it. Dropped, it closes and puts the player's settings back
pub struct Session {
    g: Game,
    /// where the frames for the blur arrive
    listener: TcpListener,
    /// settings of this PC's player that the game would remember
    old: Vec<(String, String)>,
    /// crosshair code that the game shows, and what it means if the game had to be asked
    crosshair: Option<(String, Option<Vec<u8>>)>,
}

impl Session {
    fn open(s: &Shot, on: Step) -> Result<Session, String> {
        let t = Instant::now();
        let mut g = Game::start(s, &|stage| on([0, 6][stage as usize], 100))?;
        g.fps = s.fps as usize;
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let old = setup(&mut g, s, port)?;
        log::info!("cs2: game and demo ready in {:.1} s", t.elapsed().as_secs_f64());
        Ok(Session { g, listener, old, crosshair: None })
    }

    /// Closes the game after the last moment
    pub fn close(mut self) -> Result<(), String> {
        let back: Vec<String> = self.old.iter().map(|(n, v)| format!("{n} {v}")).collect();
        self.g.run("back", &back)?;
        let t = Instant::now();
        drop(self);
        log::info!("cs2: closed in {:.1} s", t.elapsed().as_secs_f64());
        stopped()
    }

    /// The crosshair of the demo's player where the game doesn't show it by itself
    fn show_crosshair(&mut self, s: &Shot, info: &Info) -> Result<(), String> {
        let file = s.dir.join("data").join("crosshair.json");
        if let Some((_, known)) = self.crosshair.as_ref().filter(|c| c.0 == info.crosshair) {
            return known.as_ref().map_or(Ok(()), |k| fs::write(file, k)).map_err(|e| format!("crosshair.json: {e}"));
        }
        let g = &mut self.g;
        let decoded = crosshair::decode(&info.crosshair, s.height);
        let mut asked = None;
        if let Some(theirs) = decoded.as_ref().filter(|_| crosshair::is_old(&info.crosshair)) {
            // CS2 shows the crosshair of this PC's player for these: so that one becomes the other
            let names: Vec<&str> = theirs.keys().map(String::as_str).filter(|n| !self.old.iter().any(|o| o.0 == *n)).collect();
            if !names.is_empty() { self.old.extend(g.values(&names)?); }
            game::lend(theirs);
            g.run("x", &theirs.iter().map(|(n, v)| format!("{n} {}", v.as_str().unwrap_or_default())).collect::<Vec<_>>())?;
        } else if decoded.is_none() {
            // a code of a kind that came later
            match ask_crosshair(g, &info.crosshair, &file) {
                Ok(()) => asked = fs::read(&file).ok(),
                Err(e) => {
                    stopped()?;
                    log::warn!("cs2: crosshair: {e}");
                }
            }
        }
        self.crosshair = Some((info.crosshair.clone(), asked));
        Ok(())
    }
}

/// Records a moment. `game`: the one from the moment before, or none yet; after an error it is closed, and before a
/// moment of another demo
pub fn record(game: &mut Option<Session>, s: &Shot, on: Step) -> Result<(), String> {
    if let Some(other) = game.take_if(|o| !o.g.plays(&s.demo)) && let Err(e) = other.close() {
        stopped()?;
        log::warn!("cs2: {e}");
    }
    let info = Info::read(s)?;
    let (out, raw) = (s.dir.join("cs2"), s.dir.join("cs2_raw"));
    for d in [&out, &raw] {
        let _ = fs::remove_dir_all(d);
    }
    let split = s.play == Play::Split;
    for d in if split { &["clean", "hudlayer", "hudlinear"][..] } else { &["color", "hud", "hudlayer", "hudlinear", "depth"] } {
        fs::create_dir_all(out.join(d)).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&raw).map_err(|e| e.to_string())?;
    write_crosshair(s, &info)?;
    let res = match game.take().map_or_else(|| Session::open(s, on), Ok) {
        Ok(mut open) => play(&mut open, s, &info, &out, &raw, on).map(|_| *game = Some(open)),
        Err(e) => Err(e),
    };
    let res = res.and_then(|_| convert(s, &info, &out, &raw, on));
    // a failed test, or one with KEEP, leaves the recording for a look
    if !(cfg!(test) && (res.is_err() || std::env::var_os("KEEP").is_some())) { let _ = fs::remove_dir_all(&raw); }
    res
}

/// What the CS:GO side needs from this one when the clip is only CS:GO: cs2/cam.csv and data/crosshair.json
pub fn without_game(s: &Shot) -> Result<(), String> {
    let (data, out) = (s.dir.join("data"), s.dir.join("cs2"));
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    // eyes from the demo: the landing dip and the height on slopes, which CS2 works out itself, are missing
    let cam = fs::read_to_string(data.join("cam.csv")).map_err(|e| format!("cam.csv: {e}"))?;
    let cam: String = cam.split_inclusive('\n').take(s.frames + 1).collect();
    fs::write(out.join("cam.csv"), cam).map_err(|e| format!("cam.csv: {e}"))?;
    write_crosshair(s, &Info::read(s)?)
}

/// The crosshair of the demo's player for the CS:GO side: data/crosshair.json with the console variables of CS2,
/// {"cl_crosshairstyle": "4", ...}, sizes in pixels of the recording. No file: the code can't be read
fn write_crosshair(s: &Shot, info: &Info) -> Result<(), String> {
    let to = s.dir.join("data").join("crosshair.json");
    let _ = fs::remove_file(&to);
    match crosshair::decode(&info.crosshair, s.height) {
        Some(m) => fs::write(to, format!("{:#}", serde_json::Value::Object(m))).map_err(|e| format!("crosshair.json: {e}")),
        None => {
            log::warn!("cs2: unknown crosshair code {:?}", info.crosshair);
            Ok(())
        }
    }
}

/// What this side makes of every frame of the clip
struct Want {
    /// a finished picture, in hud/ or clean/
    picture: Vec<bool>,
    /// it is motion blurred
    blurred: Vec<bool>,
    /// depth and separate layers
    layers: Vec<bool>,
}

fn want(s: &Shot) -> Result<Want, String> {
    if !s.has(false) { return Err("CS2 is not in this clip".into()); }
    let all = |f: &dyn Fn(usize) -> bool| (0..s.frames).map(f).collect::<Vec<bool>>();
    let w = Want { picture: all(&|k| s.seen(false, k)), blurred: all(&|k| s.blur > 0.0 && s.seen(false, k) && !s.sharp(k)), layers: all(&|k| s.layered(k)) };
    if !w.picture.contains(&true) { return Err("CS2 is not in this clip".into()); }
    Ok(w)
}

/// What the game records during a frame of the clip
#[derive(Clone, Copy, PartialEq, Debug)]
struct State {
    screen: bool,
    layers: bool,
    /// recorded frames per video frame
    mult: usize,
}

/// Stretches without blur or without layers that are shorter than this aren't worth another recording: it can begin
/// up to 16 ticks late. These three are frames at 60 fps
const WORTH: usize = 40;
/// The layers are switched on this many frames early, a recording can begin 8 ticks late
const AHEAD: i64 = 10;

/// Fewest frames at one rate
const BRIEF: usize = 20;

/// The first run of equal values that is too short, unless it is everything
fn brief(v: &[usize], least: usize) -> Option<(usize, usize)> {
    let mut a = 0;
    for run in v.chunk_by(|a, b| a == b) {
        if run.len() < least && run.len() < v.len() { return Some((a, a + run.len())); }
        a += run.len();
    }
    None
}

/// The recording of every frame from `first` on. `rate`: recorded frames that the blur needs, from the same one on.
/// `times`: the video has so many times 60 frames per second
fn states(w: &Want, first: i64, rate: &[usize], half: f64, times: usize) -> Vec<State> {
    let near = |v: &[bool], i: usize, back: i64, on: i64| {
        let k = first + i as i64;
        (k - back..=k + on).any(|k| k >= 0 && v.get(k as usize) == Some(&true))
    };
    let n = rate.len();
    let (worth, ahead, least, most_layers) = (WORTH * times, AHEAD * times as i64, BRIEF * times, LAYER_RATE / times);
    // short stretches of `false` go
    let close = |v: Vec<bool>| -> Vec<bool> { v.chunk_by(|a, b| a == b).flat_map(|c| vec![c[0] || c.len() < worth; c.len()]).collect() };
    let r = half.ceil() as i64;
    let layers = close((0..n).map(|i| near(&w.layers, i, 0, ahead)).collect());
    let raw: Vec<bool> = if w.blurred.contains(&true) { close((0..n).map(|i| near(&w.blurred, i, r + 1, r + 3 * times as i64)).collect()) } else { vec![false; n] };
    let mut mult: Vec<usize> = (0..n).map(|i| if raw[i] { rate[i] } else { 1 }).collect();
    let mut i = 0;
    while i < n {
        let end = (i..n).find(|j| (layers[*j], raw[*j]) != (layers[i], raw[i])).unwrap_or(n);
        let part = &mut mult[i..end];
        if raw[i] && layers[i] {
            let most = part.iter().copied().max().unwrap_or(most_layers).min(most_layers);
            part.fill(most);
        } else if raw[i] {
            // what the layers have left of a stretch may be too short for a rate of its own
            while let Some((a, b)) = brief(part, least) {
                let around = [a.checked_sub(1).map(|i| part[i]), part.get(b).copied()].into_iter().flatten().max().unwrap_or(0);
                let own = part[a];
                if own > around {
                    let end = (a + least).min(part.len());
                    part[end.saturating_sub(least)..end].fill(own);
                } else {
                    part[a..b].fill(around);
                }
            }
        }
        i = end;
    }
    (0..n).map(|i| State { screen: layers[i] || raw[i] || near(&w.picture, i, 1, 1), layers: layers[i], mult: mult[i] }).collect()
}

// ---- in the game ----

fn play(open: &mut Session, s: &Shot, info: &Info, out: &Path, raw: &Path, on: Step) -> Result<(), String> {
    on(20, 100);
    open.show_crosshair(s, info)?;
    let (g, listener) = (&mut open.g, &open.listener);
    (g.raw, g.over) = (raw.to_path_buf(), info.over);
    let (fps, times) = (s.fps as i64, s.times());
    let unit = UNIT / times as i64;
    let at = |f: f64| s.from as f64 + f * TICK / fps as f64;
    let w = want(s)?;
    let half = s.blur as f64 / 2.0;
    let needed = |k: &usize| w.picture[*k] || w.layers[*k];
    let (lo, hi) = ((0..s.frames).find(needed).unwrap_or(0), (0..s.frames).rfind(needed).unwrap_or(0));
    // frames fall on the clip's own only from every 16th tick on
    let start = s.from - PRE + (at(lo as f64) as i64 - s.from).div_euclid(PRE) * PRE;
    let first = (start - s.from) * fps / TICK as i64;
    let end = at(hi as f64 + half).ceil() as i64 + 3;

    let weapon: String = g.values(&VIEWMODEL)?.iter().map(|(n, v)| format!("{n} {v}\n")).collect();
    fs::write(s.dir.join("data").join("viewmodel.txt"), weapon).map_err(|e| format!("viewmodel.txt: {e}"))?;
    let split = s.play == Play::Split;
    if split {
        g.bare = true;
        for c in ["cl_drawhud 0", "mirv_noflash 0"] { g.ask(c, 100)?; }
    }
    let t = Instant::now();
    let mut need = rates(s, first..=hi as i64 + half.ceil() as i64 + 1, half);
    let eyes = Eyes::read(s, info)?;
    let (mut late, mut lost) = (false, 0);
    loop {
        let states = states(&w, first, &need.0, half, times);
        let mut plan = Plan::new(s.from, start, unit);
        let mut k = first;
        let mut before = false;
        for part in states.chunk_by(|a, b| a == b) {
            // the last frame with layers has to be over
            let tick = if before && !part[0].layers { at(k as f64).ceil() as i64 + 2 } else { at(k as f64) as i64 };
            plan.add(tick, part[0]);
            (before, k) = (part[0].layers, k + part.len() as i64);
        }
        let raw_takes: Vec<(i64, i64, i64)> = (0..plan.takes.len())
            .filter(|i| plan.takes[*i].screen == Screen::Raw)
            .map(|i| (plan.first[i], unit / plan.takes[i].mult as i64, plan.first.get(i + 1).copied().unwrap_or(((end - s.from) * FPS as i64 * UNIT) / TICK as i64)))
            .collect();
        log::info!("cs2: recordings {:?}", plan.takes.iter().map(|t| (t.at - s.from, t.mult, t.layers.len())).collect::<Vec<_>>());
        if raw_takes.is_empty() {
            g.play(info.slot, &plan.takes, end, lost > 0, &|| ())?;
        } else {
            let b = pic::Blur {
                blur: s.blur,
                unit,
                takes: raw_takes.iter().map(|r| (r.0, r.1)).collect(),
                frames: (0..s.frames).filter(|k| w.blurred[*k]).collect(),
                size: (s.width as usize, s.height as usize),
                dir: out.join(if split { "clean" } else { "hud" }),
                sharp: (w.layers.clone(), raw.join("sharp")),
                turns: (0..s.frames).map(|k| usize::try_from(k as i64 - first).ok().and_then(|i| need.1.get(i).copied()).unwrap_or_default()).collect(),
            };
            let expect = raw_takes.iter().map(|(from, step, to)| (to - from) / step).sum::<i64>().max(1);
            log::info!("cs2: {expect} frames for the blur");
            let l = listener.try_clone().map_err(|e| e.to_string())?;
            blurred(g, info, l, &b, (&plan.takes, end, lost > 0), &|d| on(20 + (38 * d as u64 / expect as u64).min(38), 100))?;
        }
        // the raw frames carry no numbers: the cameras tell whether they are where the blur took them to be
        let wrong = plan.takes.iter().zip(&plan.first).find_map(|(t, first)| match Cam::read(&raw.join(&t.name).join("take0000"), info, s) {
            Ok(c) if c.at[0] == *first => None,
            Ok(c) => Some(format!("{} starts at {} and not at {first}", t.name, c.at[0])),
            Err(e) => Some(e),
        });
        let away = plan.takes.iter().filter(|t| t.screen != Screen::Off || !t.layers.is_empty()).find_map(|t| eyes.away(&Cam::read(&raw.join(&t.name).join("take0000"), info, s).ok()?));
        match (wrong, away) {
            (None, None) => break,
            (Some(wrong), _) => {
                log::warn!("cs2: {wrong}");
                if late { return Err(t!("CS2 recorded the frames at a wrong time, try again").into()); }
                // once more in the simplest way
                late = true;
                need.0.fill(RATES[0] / times);
            }
            (None, Some(away)) => {
                log::warn!("cs2: pictures: {away}");
                lost += 1;
                if lost == TRIES { return Err(t!("CS2 kept showing something else instead of the player, try again").into()); }
            }
        }
        for t in &plan.takes { let _ = fs::remove_dir_all(raw.join(&t.name)); }
        let _ = fs::remove_dir_all(raw.join("sharp"));
    }
    log::info!("cs2: pictures in {:.1} s", t.elapsed().as_secs_f64());
    on(60, 100);

    let t = Instant::now();
    if split {
        // the white of a flashbang is in the pictures already
        g.bare = false;
        for c in ["cl_drawhud 1", "mirv_noflash 1"] { g.ask(c, 100)?; }
    }
    let sound = Take { at: s.from - PRE, name: "sound".into(), screen: Screen::Off, layers: if split { &HUD } else { &[] }, mult: 1 };
    // CS:GO takes the height of the eyes from this one, and the clip its sound
    for n in 1.. {
        g.play(info.slot, std::slice::from_ref(&sound), s.to + 6, n > 1 || !(split || cfg!(test) && std::env::var_os("LOOSE").is_some()), &|| ())?;
        let take = raw.join(&sound.name).join("take0000");
        let Some((what, say)) = eyes.fault(Cam::read(&take, info, s)) else { break };
        log::warn!("cs2: sound: {what}");
        if n == TRIES { return Err(say); }
        // there is none if nothing was recorded
        let _ = fs::remove_dir_all(raw.join(&sound.name));
    }
    log::info!("cs2: sound and camera in {:.1} s", t.elapsed().as_secs_f64());
    on(75, 100);
    if cfg!(test) { let _ = fs::write(raw.join("console.txt"), g.since(0)); }
    stopped()
}

/// Recordings back to back and the time of their first frames, in 1/UNIT of a 60th of a second from the clip start
struct Plan {
    from: i64,
    start: i64,
    /// time steps in a video frame
    unit: i64,
    takes: Vec<Take>,
    first: Vec<i64>,
}

impl Plan {
    fn new(from: i64, start: i64, unit: i64) -> Plan {
        Plan { from, start, unit, takes: Vec::new(), first: Vec::new() }
    }

    /// Adds a recording from `tick` on, or a few ticks later: its frames have to fall on the clip's.
    /// A command of a tick runs in the first frame that is not before it. That one still belongs to the
    /// old recording, and the new one starts a step of the old rate later. Real frames come a little late (a
    /// unit or so), so ticks right behind a frame are left out: that frame could run the command already
    fn add(&mut self, tick: i64, state: State) {
        let mult = state.mult;
        let time = |t: i64| (t - self.from) * UNIT * FPS as i64 / TICK as i64;
        let (mut at, mut first) = (self.start, time(self.start));
        if let Some(old) = self.takes.last() {
            let step = self.unit / old.mult as i64;
            (at, first) = (tick.max(old.at + 1)..)
                .map(|t| (t, (time(t) + step - 1).div_euclid(step) * step))
                .find(|(t, runs)| runs - time(*t) <= step - 2 && (runs + step) % (self.unit / mult as i64) == 0)
                .map(|(t, runs)| (t, runs + step))
                .unwrap_or_default();
        }
        self.first.push(first);
        let screen = if !state.screen { Screen::Off } else if mult == 1 { Screen::Png } else { Screen::Raw };
        self.takes.push(Take { at, name: format!("part{}", self.takes.len()), screen, layers: if state.layers { &LAYERS } else { &[] }, mult });
    }
}

/// For every video frame of `frames`, from the turns and steps of the player in data/: recorded frames per video frame
/// that the blur needs, and how far the picture moves because the player turns, pixels. `half`: half of the exposure
fn rates(s: &Shot, frames: std::ops::RangeInclusive<i64>, half: f64) -> (Vec<usize>, Vec<(f64, f64)>) {
    let fps = s.fps as f64;
    let data = s.dir.join("data");
    let b = fs::read(data.join("frames.bin")).unwrap_or_default();
    let word = |o: usize| b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    let (n, players) = (word(8) as usize, word(12) as usize);
    // the player comes first in every tick: x y z, velocity, pitch, yaw
    let cell = |t: f64, i: usize| f32::from_bits(word(16 + (t.max(0.0) as usize).min(n.saturating_sub(1)) * players * 48 + i * 4)) as f64;
    let zoom: Vec<(f64, f64)> = fs::read_to_string(data.join("clip.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix("fov ")?.split_once(' '))
        .filter_map(|(t, v)| Some((t.parse().ok()?, v.parse().ok()?)))
        .collect();
    let wide = s.width as f64;
    // widths per video frame: turn to the side and up, steps
    let speed = |k: i64| {
        let t = k as f64 * TICK / fps - LAG;
        let turn = |a: f64, b: f64| {
            let yaw = (cell(b, 7) - cell(a, 7) + 540.0).rem_euclid(360.0) - 180.0;
            let per = |deg: f64| deg.to_radians() * TICK / fps / (b - a);
            (per(yaw * cell(a, 6).to_radians().cos()), -per(cell(b, 6) - cell(a, 6)))
        };
        let most = (-1..=1).map(|d| turn(t + d as f64, t + d as f64 + 1.0)).map(|v| v.0.hypot(v.1)).fold(0.0, f64::max);
        // walls are around 200 units away
        let walk = cell(t, 3).hypot(cell(t, 4)) / fps / 200.0;
        let fov = zoom.iter().rev().find(|z| z.0 <= t.max(0.0)).map_or(0.0, |z| z.1);
        let look = 0.5 / if fov > 0.0 { (fov / 2.0).to_radians().tan() } else { 1.0 };
        let mean = turn(t - 1.0, t + 1.0);
        (most * look, walk * look, (mean.0 * look * wide, mean.1 * look * wide))
    };
    let rates = RATES.map(|r| r / s.times());
    let speeds: Vec<(f64, f64, (f64, f64))> = frames.map(speed).collect();
    let k: Vec<usize> = speeds
        .iter()
        .map(|(turn, walk, _)| rates.iter().copied().find(|r| *turn <= *r as f64 * TURN && *walk <= *r as f64 * WALK).unwrap_or(rates[rates.len() - 1]))
        .collect();
    let spread = |v: &[usize], r: usize, f: fn(usize, usize) -> usize| -> Vec<usize> {
        (0..v.len()).map(|i| v[i.saturating_sub(r)..(i + r + 1).min(v.len())].iter().copied().reduce(f).unwrap_or(0)).collect()
    };
    // all frames that a fast one is blended into, and no slow part shorter than half a second
    let k = spread(&k, half.ceil() as usize + 2 * s.times(), usize::max);
    let long = 15 * s.times();
    (spread(&spread(&k, long, usize::max), long, usize::min), speeds.into_iter().map(|v| v.2).collect())
}

/// Streams and the look of the picture. Returns the changed settings that the game would remember
fn setup(g: &mut Game, s: &Shot, port: u16) -> Result<Vec<(String, String)>, String> {
    g.ask("mirv_cvar_unhide_all", 300)?;
    // the first two were set before the demo loaded
    let old = g.values(&game::CVARS[2..].iter().map(|c| c.0).collect::<Vec<_>>())?;
    let mut c: Vec<String> = vec!["sv_cheats 1".into()];
    c.extend(game::CVARS.iter().map(|(n, v)| format!("{n} {v}")));
    c.extend(["cl_drawhud 1", "demoui"].map(String::from));
    let ff = crate::rec::ffmpeg::for_hlae(&s.hlae.to_string_lossy());
    let mut set = |name: &str, out: &str| c.extend(crate::rec::ffmpeg::hlae_setting(name, out, ff.as_deref()).lines().map(String::from));
    set("cg_png", "-c:v png -pred mixed -compression_level 1 -pix_fmt rgb24 -threads 4 {QUOTE}{AFX_STREAM_PATH}\\%05d.png{QUOTE}");
    set("cg_raw", &format!("-f rawvideo -pix_fmt rgb24 tcp://127.0.0.1:{port}"));
    let [clean, black, white, depth] = LAYERS;
    c.extend([
        format!("mirv_streams add normal {clean}"),
        format!("mirv_streams edit {clean} capture beforeUi"),
        format!("mirv_streams edit {clean} settings cg_png"),
        format!("mirv_streams add hudBlack {black}"),
        format!("mirv_streams edit {black} settings cg_png"),
        format!("mirv_streams add hudWhite {white}"),
        format!("mirv_streams edit {white} settings cg_png"),
        format!("mirv_streams add depth {depth}"),
        format!("mirv_streams edit {depth} captureType depthFZIP"),
        format!("mirv_streams edit {depth} depthMode pyramidalLinear"),
        format!("mirv_streams edit {depth} depthVal 0"),
        format!("mirv_streams edit {depth} depthValMax {}", pic::FAR),
        format!("mirv_streams edit {depth} depthChannels gray"),
        "mirv_streams record cam enabled 1".into(),
    ]);
    g.run("set", &c)?;
    Ok(old)
}

const CROSSHAIR: [&str; 33] = [
    "cl_crosshair_drawoutline", "cl_crosshair_dynamic_maxdist_splitratio", "cl_crosshair_dynamic_splitalpha_innermod",
    "cl_crosshair_dynamic_splitalpha_outermod", "cl_crosshair_dynamic_splitdist", "cl_crosshair_dynamic_spread_limit",
    "cl_crosshair_friendly_warning", "cl_crosshair_gap", "cl_crosshair_length", "cl_crosshair_outlinethickness", "cl_crosshair_recoil",
    "cl_crosshair_screen_height", "cl_crosshair_sniper_width", "cl_crosshair_t", "cl_crosshair_thickness", "cl_crosshairalpha",
    "cl_crosshaircolor", "cl_crosshaircolor_a", "cl_crosshaircolor_b", "cl_crosshaircolor_g", "cl_crosshaircolor_r", "cl_crosshairdot",
    "cl_crosshairgap", "cl_crosshairgap_useweaponvalue", "cl_crosshairoutline_a", "cl_crosshairoutline_b", "cl_crosshairoutline_g",
    "cl_crosshairoutline_r", "cl_crosshairsize", "cl_crosshairstyle", "cl_crosshairthickness", "cl_crosshairusealpha", "crosshair",
];

/// Lets the game read the crosshair code of the demo's player and writes what it means to `to`. The settings
/// of this PC's player are back right after
fn ask_crosshair(g: &mut Game, code: &str, to: &Path) -> Result<(), String> {
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') { return Err(format!("no usable code in the demo: {code:?}")); }
    let own = g.values(&CROSSHAIR)?;
    // two values that no code sets together: still there afterwards, the game didn't take the code
    let mark = [("cl_crosshaircolor_r", "3"), ("cl_crosshairoutline_g", "7")];
    let set = |list: &[(String, String)]| list.iter().map(|(n, v)| format!("{n} {v}")).collect::<Vec<_>>();
    let mut lines = mark.map(|(n, v)| format!("{n} {v}")).to_vec();
    lines.push(format!("apply_crosshair_code {code}"));
    let theirs = g.run("x", &lines).and_then(|_| g.values(&CROSSHAIR));
    g.run("y", &set(&own))?;
    let theirs = theirs?;
    if g.values(&CROSSHAIR)? != own { log::warn!("cs2: the player's own crosshair didn't come back at once, its settings file does"); }
    if theirs.is_empty() || mark.iter().all(|(n, v)| theirs.iter().any(|t| t.0 == *n && t.1 == *v)) { return Err(format!("CS2 didn't take the code {code}")); }
    let map: serde_json::Map<String, serde_json::Value> = theirs.into_iter().map(|(n, v)| (n, v.into())).collect();
    fs::write(to, format!("{:#}", serde_json::Value::Object(map))).map_err(|e| e.to_string())
}

/// Plays the takes; their raw frames are blurred as they come
fn blurred(g: &mut Game, info: &Info, l: TcpListener, b: &pic::Blur, (takes, end, hold): (&[Take], i64, bool), on: &dyn Fn(usize)) -> Result<(), String> {
    let (stop, done) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let work = {
        let (b, stop, done) = (b.clone(), stop.clone(), done.clone());
        std::thread::spawn(move || pic::receive(l, &b, &stop, &done))
    };
    // on an error the closing game ends the connection, and the thread with it
    let played = g.play(info.slot, takes, end, hold, &|| on(done.load(Ordering::Relaxed)));
    stop.store(true, Ordering::SeqCst);
    played?;
    let t = Instant::now();
    while !work.is_finished() {
        if t.elapsed().as_secs() > 60 { return Err(t!("the recorded frames didn't arrive from CS2").into()); }
        nap(50)?;
    }
    let n = work.join().map_err(|_| "blur thread")??;
    if n < b.frames.len() {
        log::warn!("cs2: {n} blurred frames of {}", b.frames.len());
        return Err(t!("the recorded frames didn't arrive from CS2").into());
    }
    Ok(())
}

impl Game {
    /// Plays the demo up to `end` and records the takes, each into <raw>/<name>/take0000. `hold`: the camera is put on
    /// the player again and again during the recording too, not only before it
    fn play(&mut self, slot: usize, takes: &[Take], end: i64, hold: bool, on: &dyn Fn()) -> Result<(), String> {
        if self.ended { self.again()?; }
        self.ended = self.over.is_some_and(|o| end > o);
        let raw = self.raw.display().to_string().replace('\\', "/");
        let who = ["spec_mode 2".to_string(), format!("spec_player {slot}")];
        let lines = |list: &[&str]| list.iter().map(|l| l.to_string()).collect::<Vec<_>>();
        // frames as short as they get, so that the recording starts right at its tick
        let fast = self.cfg("f", &lines(&["host_framerate 6400"]))?;
        // the player's own HUD brings its radar even without a HUD: off again behind it
        let hud = ["mirv_pov_parts 16383", "mirv_pov false", "mirv_pov true", "cl_drawhud_force_radar -1"];
        let pov = self.cfg("p", &[&who[..], &lines(&hud[..if self.bare { 4 } else { 3 }])[..]].concat())?;
        // it must not play on to the end of the match, see `ended`
        let finish = self.cfg("e", &lines(&["mirv_streams record end", "host_framerate 0", "demo_pause"]))?;
        let start = takes[0].at;
        let mut go = vec!["mirv_cmd clear".into(), format!("mirv_cmd addAtTick {} \"{pov}\"", (start - LEAD).max(1)), format!("mirv_cmd addAtTick {} \"{fast}\"", start - 2)];
        let back = self.cfg("w", &who)?;
        // a test looks whether a lost camera is noticed
        let loose = cfg!(test) && !hold && std::env::var_os("LOOSE").is_some();
        go.extend(holds(start, end, hold).filter(|_| !loose).map(|t| format!("mirv_cmd addAtTick {t} \"{back}\"")));
        for (i, t) in takes.iter().enumerate() {
            let mut c = if i == 0 { who.to_vec() } else { lines(&["mirv_streams record end"]) };
            c.push(format!("mirv_streams record screen enabled {}", (t.screen != Screen::Off) as u8));
            c.push(format!("mirv_streams record screen settings {}", if t.screen == Screen::Raw { "cg_raw" } else { "cg_png" }));
            c.extend(LAYERS.map(|l| format!("mirv_streams edit {l} record {}", t.layers.contains(&l) as u8)));
            c.push(format!("mirv_streams record fps {}", self.fps * t.mult));
            c.push(format!("mirv_streams record name \"{raw}/{}\"", t.name));
            c.push("mirv_streams record start".into());
            go.push(format!("mirv_cmd addAtTick {} \"{}\"", t.at, self.cfg(&format!("s{i}"), &c)?));
        }
        go.extend([format!("mirv_cmd addAtTick {end} \"{finish}\""), "demo_resume".into(), format!("demo_gototick {}", (start - LEAD - 76).max(1))]);
        let go = self.cfg("go", &go)?;
        let mark = self.mark();
        self.ask(&go, 200)?;
        let ended = Game::ran("e");
        let limit = 240 + (end - start) as u64;
        if !self.wait(mark, &|t| t.contains(&ended), limit, on)? { return Err(t!("CS2 didn't get to the end of the moment").into()); }
        let written = |t: &str| t.rfind(&ended).is_some_and(|i| t[i..].find("Finishing movie").is_some_and(|j| t[i + j..].contains("done")));
        self.wait(mark, &written, 60, on)?;
        Ok(())
    }
}

/// Ticks on which the camera is put on the player again
fn holds(start: i64, end: i64, hold: bool) -> impl Iterator<Item = i64> {
    let last = if hold { end } else { start - 4 };
    (start - LEAD + HOLD..last).step_by(HOLD as usize).filter(|t| *t > 1)
}

// ---- the recorded files ----

/// The player's eyes at every 60th of a second of the clip until the match is over, worked out from the demo
struct Eyes(Vec<[f64; 3]>);

impl Eyes {
    fn read(s: &Shot, info: &Info) -> Result<Eyes, String> {
        let text = fs::read_to_string(s.dir.join("data").join("cam.csv")).map_err(|e| format!("cam.csv: {e}"))?;
        let until = info.over.map_or(usize::MAX, |o| ((o - s.from).max(0) * FPS as i64 / TICK as i64) as usize);
        Ok(Eyes(text.lines().skip(1).take(until).filter_map(|l| l.split(',').skip(1).take(3).filter_map(|v| v.parse().ok()).collect::<Vec<f64>>().try_into().ok()).collect()))
    }

    /// What is wrong with a recording whose camera wasn't in the player's eyes
    fn away(&self, cam: &Cam) -> Option<String> {
        let far: Vec<(i64, f64)> = cam.at.iter().zip(&cam.rows).filter(|(at, _)| *at % UNIT == 0).filter_map(|(at, r)| {
            let e = self.0.get(usize::try_from(at / UNIT).ok()?)?;
            Some((at / UNIT, (0..3).map(|i| (r[i + 1] - e[i]).powi(2)).sum::<f64>().sqrt()))
        }).filter(|f| f.1 > AWAY).collect();
        // a single frame may be a jump of the player that the demo makes in one step
        let most = far.iter().map(|f| f.1).fold(0.0, f64::max);
        (far.len() > 3).then(|| format!("the camera is not with the player in {} frames, from {} on, at most {most:.0} units away", far.len(), far[0].0))
    }
}

impl Eyes {
    /// Why a recording has to be made again: for the log, and for the user when it was the last try
    fn fault(&self, cam: Result<Cam, String>) -> Option<(String, String)> {
        match cam {
            Ok(c) => self.away(&c).map(|a| (a, t!("CS2 kept showing something else instead of the player, try again").into())),
            // a hiccup of the game: frames at a wrong time, or none at all
            Err(e) => Some((e.clone(), e)),
        }
    }
}

/// Camera of a take: one line per recorded frame
struct Cam {
    /// time of every frame from the clip start, in 1/UNIT of a 60th of a second
    at: Vec<i64>,
    /// time, x, y, z, roll, pitch, yaw, horizontal field of view
    rows: Vec<[f64; 8]>,
}

impl Cam {
    fn read(take: &Path, info: &Info, s: &Shot) -> Result<Cam, String> {
        let bad = || t!("CS2 recorded nothing: no camera in {dir}", dir = take.display());
        let f = fs::read_dir(take).map_err(|_| bad())?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "cam")).ok_or_else(bad)?;
        let text = fs::read_to_string(f).map_err(|e| e.to_string())?;
        let rows: Vec<[f64; 8]> = text
            .lines()
            .filter(|l| l.starts_with(|c: char| c == '-' || c.is_ascii_digit()))
            .filter_map(|l| l.split_whitespace().filter_map(|x| x.parse().ok()).collect::<Vec<f64>>().try_into().ok())
            .collect();
        let [a, .., z] = &rows[..] else { return Err(bad()) };
        let second = (FPS as i64 * UNIT) as f64;
        let time = |r: &[f64; 8]| (r[0] - info.offset - s.from as f64 / TICK) * second;
        let step = ((time(z) - time(a)) / (rows.len() - 1) as f64).round();
        // the file rounds the times to a quarter of a millisecond, and the frames come a little late, never early
        let mean = rows.iter().enumerate().map(|(i, r)| time(r) - i as f64 * step).sum::<f64>() / rows.len() as f64;
        let first = ((mean + 0.3) / step).floor() * step;
        let off = rows.iter().enumerate().map(|(i, r)| (time(r) - first - i as f64 * step).abs()).fold(0.0, f64::max) / second;
        log::info!("cs2: {}: {} frames from {first} by {step}, {:.2} ms late, at most {:.2}", take.display(), rows.len(), (mean - first) / second * 1000.0, off * 1000.0);
        if step < 1.0 || off > 0.001 { return Err(t!("CS2 recorded the frames at a wrong time, try again").into()); }
        let at = (0..rows.len()).map(|i| (first + i as f64 * step) as i64).collect();
        Ok(Cam { at, rows })
    }
}

fn convert(s: &Shot, info: &Info, out: &Path, raw: &Path, on: Step) -> Result<(), String> {
    let t = Instant::now();
    let take = |n: &str| raw.join(n).join("take0000");
    let png = |f: i64| format!("{f:05}.png");
    let size = (s.width as usize, s.height as usize);
    let w = want(s)?;
    let split = s.play == Play::Split;
    let unit = UNIT / s.times() as i64;
    let mut names: Vec<String> = fs::read_dir(raw).map_err(|e| e.to_string())?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("part")).collect();
    names.sort_by_key(|n| n[4..].parse::<usize>().unwrap_or(0));
    let on_disk = |k: i64, v: &[bool]| k >= 0 && v.get(k as usize) == Some(&true);
    // where every frame with layers is: folder, number in it, finished picture
    let mut place: HashMap<usize, (PathBuf, usize, PathBuf)> = HashMap::new();
    // the game numbers its pictures from 1 and the depth from 0: names of the clip's frames instead
    for n in &names {
        let dir = take(n);
        // without pictures it only bridged a gap
        let (screen, layers) = (dir.join(png(1)).exists(), dir.join(LAYERS[0]).exists());
        for (i, at) in Cam::read(&dir, info, s)?.at.iter().enumerate().filter(|(_, at)| *at % unit == 0) {
            let (f, own) = (at / unit, dir.join(png(i as i64 + 1)));
            if layers && on_disk(f, &w.layers) {
                place.insert(f as usize, (dir.clone(), i, if screen { own } else { raw.join("sharp").join(png(f)) }));
            } else if screen && on_disk(f, &w.picture) && !w.layers[f as usize] && !w.blurred[f as usize] {
                let _ = fs::rename(own, out.join(if split { "clean" } else { "hud" }).join(png(f)));
            }
        }
    }
    let gone = |f: usize| t!("CS2 left out frame {f} of the recording, try again", f);
    let layered: Vec<usize> = (0..s.frames).filter(|k| w.layers[*k]).collect();
    if let Some(f) = layered.iter().find(|f| !place.contains_key(f)) { return Err(gone(*f)); }
    let done = AtomicUsize::new(0);
    let total = layered.len();
    pic::parallel(total, &|i| {
        stopped()?;
        let f = layered[i];
        let name = png(f as i64);
        let (dir, n, hud) = &place[&f];
        let [clean, black, white, depth] = LAYERS.map(|l| dir.join(l));
        let rec = png(*n as i64 + 1);
        pic::layers(&[hud.clone(), clean.join(&rec), black.join(&rec), white.join(&rec)], out, &name, size)?;
        pic::depth(&depth.join(format!("{n:05}.exr")), &out.join("depth").join(&name), size)?;
        // blurred frames stay as they are
        if w.picture[f] && !w.blurred[f] { fs::rename(hud, out.join("hud").join(&name)).map_err(|e| format!("{}: {e}", hud.display()))?; }
        on(80 + 19 * done.fetch_add(1, Ordering::Relaxed) as u64 / total as u64, 100);
        Ok(())
    })?;
    let pictures = out.join(if split { "clean" } else { "hud" });
    if let Some(f) = (0..s.frames).find(|f| w.picture[*f] && !pictures.join(png(*f as i64)).exists()) { return Err(gone(f)); }

    let whole = Cam::read(&take("sound"), info, s)?;
    let zero = whole.at.iter().position(|a| *a == 0).filter(|z| whole.rows.len() >= z + s.frames);
    let Some(zero) = zero else { return Err(t!("CS2 didn't get to the end of the moment").into()) };
    if split {
        let dir = take("sound");
        pic::parallel(s.frames, &|f| {
            stopped()?;
            let rec = png((zero + f) as i64 + 1);
            pic::hud(&dir.join(HUD[0]).join(&rec), &dir.join(HUD[1]).join(&rec), out, &png(f as i64), size)?;
            on(80 + 19 * done.fetch_add(1, Ordering::Relaxed) as u64 / s.frames as u64, 100);
            Ok(())
        })?;
    }
    let mut csv = String::from("frame,x,y,z,pitch,yaw,roll,fov_h\n");
    let eyes = fs::read_to_string(s.dir.join("data").join("cam.csv")).map_err(|e| format!("cam.csv: {e}"))?;
    let eyes: Vec<&str> = eyes.lines().skip(1).collect();
    // CS:GO stays with the player when CS2 goes to the winners
    let place = |l: &str| -> Option<[f64; 3]> { l.split(',').skip(1).take(3).filter_map(|v| v.parse().ok()).collect::<Vec<f64>>().try_into().ok() };
    // the demo's own are 60 a second
    let own = |i: usize| eyes.get(i / s.times()).copied();
    let left = info.over.and_then(|o| {
        let over = ((o - s.from).max(0) as f64 * s.fps as f64 / TICK) as usize;
        (over..s.frames).find(|i| own(*i).and_then(place).is_some_and(|e| (0..3).map(|c| (whole.rows[zero + i][c + 1] - e[c]).powi(2)).sum::<f64>().sqrt() > AWAY))
    });
    for (i, r) in whole.rows[zero..zero + s.frames].iter().enumerate() {
        if let Some((_, l)) = own(i).filter(|_| left.is_some_and(|k| i >= k)).and_then(|l| l.split_once(',')) {
            csv += &format!("{i},{l}\n");
            continue;
        }
        csv += &format!("{i},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6}\n", r[1], r[2], r[3], r[5], r[6], r[4], r[7]);
    }
    fs::write(out.join("cam.csv"), csv).map_err(|e| e.to_string())?;
    let sec = |f: usize| format!("{:.6}", f as f64 / s.fps as f64);
    let mut cmd = Command::new(&s.ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-ss", &sec(zero), "-i"]).arg(take("sound").join("audio.wav"));
    cmd.args(["-t", &sec(s.frames), "-ar", "48000", "-ac", "2", "-c:a", "pcm_s16le"]).arg(out.join("audio.wav"));
    crate::util::no_window(&mut cmd);
    let r = cmd.output().map_err(|e| format!("ffmpeg: {e}"))?;
    if !r.status.success() { return Err(format!("ffmpeg: {}", String::from_utf8_lossy(&r.stderr).trim())); }

    let mut kills = info.kills.clone();
    for k in &mut kills {
        k["frame"] = serde_json::json!((k["tick"].as_f64().unwrap_or(0.0) - s.from as f64) / TICK * s.fps as f64);
    }
    let meta = |p: PathBuf, v: serde_json::Value| fs::write(p, format!("{v:#}")).map_err(|e| e.to_string());
    if !layered.is_empty() { meta(out.join("depth").join("meta.json"), serde_json::json!({ "encoding": "log16", "far": pic::FAR, "sky": 16000 }))?; }
    meta(
        out.join("meta.json"),
        serde_json::json!({
            "fps": s.fps, "width": s.width, "height": s.height, "first_tick": s.from, "frames": s.frames, "tickrate": TICK as u32,
            "pose_lag_ticks": LAG as u32, "kills": kills, "windows": s.windows, "blur": s.blur,
        }),
    )?;
    log::info!("cs2: files in {:.1} s", t.elapsed().as_secs_f64());
    on(100, 100);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::Mode;
    use super::*;

    #[test]
    fn every_rate_finds_a_place_to_begin() {
        for times in [1, 2] {
            assert!(RATES.iter().all(|r| r % times == 0 && UNIT / times as i64 % (r / times) as i64 == 0 && UNIT / *r as i64 % 3 != 0));
        }
    }

    #[test]
    fn recordings_join_on_the_frames_of_the_clip() {
        for from in [0, 129837] {
            for t in from..from + 40 {
                let mut p = Plan::new(from, from - PRE, UNIT);
                for (i, m) in [6, 24, 12, 24, 6, 12, 1].into_iter().enumerate() { p.add(t + i as i64 * 60, State { screen: true, layers: false, mult: m }); }
                assert_eq!(p.first[0], -15 * UNIT);
                for i in 1..7 {
                    let asked = t + i as i64 * 60;
                    assert!((asked..=asked + if i == 6 { 16 } else { 8 }).contains(&p.takes[i].at), "{asked} {}", p.takes[i].at);
                    assert_eq!(p.first[i] % (UNIT / p.takes[i].mult as i64), 0);
                    // a whole number of the old recording's steps
                    assert_eq!((p.first[i] - p.first[i - 1]) % (UNIT / p.takes[i - 1].mult as i64), 0);
                }
            }
        }
    }

    #[test]
    fn a_camera_that_left_the_player_is_noticed() {
        let eyes = Eyes((0..600).map(|k| [k as f64 * 4.0, 0.0, 64.0]).collect());
        // starts before the clip, two frames in a 60th of a second, a little late
        let cam = |x: &dyn Fn(i64) -> [f64; 3]| {
            let at: Vec<i64> = (-30..1200).map(|i| i * UNIT / 2).collect();
            let rows = at.iter().map(|a| { let p = x(a.div_euclid(UNIT)); [0.0, p[0], p[1], p[2], 0.0, 0.0, 0.0, 90.0] }).collect();
            Cam { at, rows }
        };
        let good = |k: i64| [k as f64 * 4.0 - 9.0, 3.0, 50.0];
        assert_eq!(eyes.away(&cam(&good)), None);
        assert_eq!(eyes.away(&cam(&|k| if k == 200 { [0.0; 3] } else { good(k) })), None);
        // somebody else, only at first; behind the player's back; lying where somebody died
        assert!(eyes.away(&cam(&|k| if k < 90 { [0.0, 900.0, 64.0] } else { good(k) })).unwrap().contains("in 90 frames, from 0 on"));
        assert!(eyes.away(&cam(&|k| [k as f64 * 4.0 - 100.0, 0.0, 70.0])).is_some());
        assert!(eyes.away(&cam(&|_| [-390.0, 1472.0, -110.0])).is_some());

        let calm: Vec<i64> = holds(1000, 3000, false).collect();
        assert!(calm[0] > 1000 - LEAD && *calm.last().unwrap() < 1000 - 2, "nothing touches the recording");
        assert!(holds(1000, 3000, true).last().unwrap() >= 3000 - HOLD);
        assert!(holds(20, 100, true).all(|t| t > 1));
    }

    fn shot(frames: usize, mode: Mode, play: Play, windows: &[(usize, usize)], blur: f32) -> Shot {
        let p = PathBuf::new;
        Shot { demo: String::new(), steamid: String::new(), map: String::new(), from: 1000, to: 0, fps: FPS, frames, kills: vec![], mode, play, windows: windows.to_vec(), width: 960, height: 720, hq: false, blur, dir: p(), cs2: p(), csgo: p(), hlae: p(), ffmpeg: p() }
    }

    /// Every frame has what it needs, although a recording begins late
    #[test]
    fn recordings_cover_every_frame() {
        let cases = [
            shot(900, Mode::ToCsgo, Play::Every, &[(360, 420), (446, 446), (560, 610)], 2.5),
            shot(900, Mode::ToCs2, Play::Every, &[(360, 456), (520, 540)], 2.5),
            shot(900, Mode::ToCsgo, Play::One, &[(500, 596)], 2.5),
            shot(900, Mode::ToCs2, Play::One, &[(500, 596)], 4.0),
            shot(900, Mode::ToCsgo, Play::Every, &[(12, 40), (55, 90), (800, 890)], 1.0),
            shot(900, Mode::ToCsgo, Play::Every, &[(360, 420), (446, 446)], 0.0),
            shot(900, Mode::ToCsgo, Play::Split, &[], 2.5),
        ];
        for s in &cases {
            let w = want(s).unwrap();
            let half = s.blur as f64 / 2.0;
            for first in [-15, 0, 15] {
                let from = (0..s.frames).find(|k| w.picture[*k] || w.layers[*k]).unwrap() as i64;
                let first = if from == 0 { -15 } else { (from / 15) * 15 - 30 + first };
                let start = s.from + first * 16 / 15;
                // a calm picture with fast moments
                let rate: Vec<usize> = (0..s.frames as i64 + 3 - first).map(|i| if (i / 50) % 3 == 1 { 24 } else { 6 }).collect();
                let states = states(&w, first, &rate, half, 1);
                let mut plan = Plan::new(s.from, start, UNIT);
                let (mut k, mut before) = (first, false);
                for part in states.chunk_by(|a, b| a == b) {
                    let at = s.from as f64 + k as f64 * 16.0 / 15.0;
                    plan.add(if before && !part[0].layers { at.ceil() as i64 + 2 } else { at as i64 }, part[0]);
                    (before, k) = (part[0].layers, k + part.len() as i64);
                }
                let find = |time: i64| plan.takes.iter().zip(&plan.first).rfind(|t| *t.1 <= time).unwrap().0;
                for k in (0..s.frames).filter(|k| w.picture[*k] || w.layers[*k]) {
                    let here = find(k as i64 * UNIT);
                    if w.layers[k] { assert_eq!(here.layers.len(), 4, "{k} {:?} {:?}", s.windows, plan.first); }
                    if w.picture[k] { assert!(here.screen != Screen::Off, "{k}"); }
                    if w.blurred[k] {
                        let h = (half * UNIT as f64) as i64;
                        assert!((k as i64 * UNIT - h..=k as i64 * UNIT + h).all(|t| find(t).screen == Screen::Raw), "{k} {:?} {:?}", s.windows, plan.first);
                    }
                }
                let raw = plan.takes.iter().filter(|t| t.screen == Screen::Raw).count();
                assert!(plan.takes.len() <= 24 && (raw > 0) == (s.blur > 0.0), "{}", plan.takes.len());
            }
        }
    }

    /// One late frame makes a recording useless, but it is worth another try
    #[test]
    fn a_hiccup_is_recorded_again() {
        let dir = std::env::temp_dir().join(format!("fraglight_cam_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let info = Info { slot: 1, offset: 0.0, kills: vec![], over: None, crosshair: String::new() };
        let s = shot(60, Mode::ToCsgo, Play::One, &[], 0.0);
        let eyes = Eyes(vec![[0.0; 3]; 60]);
        let read = |x: f64, late: f64| {
            let rows: String = (0..60).map(|k| format!("{:.6} {x} 0 0 0 0 0 90\n", s.from as f64 / TICK + k as f64 / 60.0 + if k == 30 { late } else { 0.0 })).collect();
            fs::write(dir.join("a.cam"), rows).unwrap();
            eyes.fault(Cam::read(&dir, &info, &s)).is_some()
        };
        assert!(!read(0.0, 0.0));
        assert!(read(0.0, 0.005));
        assert!(read(500.0, 0.0));
        fs::remove_dir_all(&dir).unwrap();
        assert!(eyes.fault(Cam::read(&dir, &info, &s)).is_some());
    }

    /// Records the clip from the environment: DEMO, STEAMID, FROM, TO, WINDOWS (511-607,700-700), BLUR, SIZE (960x720), OUT;
    /// if wanted MODE (toCs2, csgo), PLAY (every, split) and HQ. LOOSE=1: the first try doesn't hold the camera on the player
    #[test]
    #[ignore]
    fn cs2_clip() {
        struct Print;
        impl log::Log for Print {
            fn enabled(&self, _: &log::Metadata) -> bool { true }
            fn log(&self, r: &log::Record) { println!("{} {}", r.level(), r.args()); }
            fn flush(&self) {}
        }
        let _ = log::set_logger(&Print).map(|_| log::set_max_level(log::LevelFilter::Info));
        let v = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} is not set"));
        let (from, to): (i64, i64) = (v("FROM").parse().unwrap(), v("TO").parse().unwrap());
        let windows = v("WINDOWS").split(',').filter_map(|w| w.split_once('-')).map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap())).collect();
        let hlae = crate::rec::hlae::own_dir().join("HLAE.exe");
        let hq = std::env::var_os("HQ").is_some();
        let (width, height) = v("SIZE").split_once('x').map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap())).unwrap();
        let s = Shot {
            demo: v("DEMO"),
            steamid: v("STEAMID"),
            map: String::new(),
            from,
            to,
            fps: FPS,
            frames: ((to - from) as f64 / TICK * FPS as f64) as usize,
            kills: vec![],
            mode: std::env::var("MODE").ok().and_then(|m| serde_json::from_value(m.into()).ok()).unwrap_or_default(),
            play: std::env::var("PLAY").ok().and_then(|m| serde_json::from_value(m.into()).ok()).unwrap_or_default(),
            windows,
            width,
            height,
            hq,
            blur: v("BLUR").parse().unwrap(),
            dir: v("OUT").into(),
            cs2: crate::steam::find_cs2().unwrap().into(),
            csgo: PathBuf::new(),
            ffmpeg: crate::ffmpeg::find(&hlae.to_string_lossy()).unwrap(),
            hlae,
        };
        super::super::CANCEL.store(false, Ordering::SeqCst);
        let data = s.dir.join("data").display().to_string();
        let t = Instant::now();
        println!("{}", crate::node::run("csgo.cjs", &[&s.demo, &s.steamid, &from.to_string(), &to.to_string(), &data]).unwrap().trim());
        println!("demo data in {:.1} s", t.elapsed().as_secs_f64());
        // CODE: another crosshair code instead of the one in the demo
        if let Ok(code) = std::env::var("CODE") {
            let p = s.dir.join("data").join("cs2.json");
            let mut j: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
            j["crosshair"] = code.into();
            fs::write(&p, j.to_string()).unwrap();
        }
        // STOP: seconds after which the stop button is pressed
        if let Some(n) = std::env::var("STOP").ok().and_then(|x| x.parse().ok()) {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(n));
                super::super::cancel();
            });
        }
        let t = Instant::now();
        let last = AtomicUsize::new(999);
        let on = |d: u64, _: u64| if last.swap(d as usize, Ordering::SeqCst) != d as usize { print!("{d}% ") };
        let r = if s.mode == Mode::Csgo { without_game(&s) } else {
            let mut game = None;
            // AGAIN=1: a second time in the same game, as the next moment of a clip
            let n = 1 + std::env::var_os("AGAIN").is_some() as usize;
            let r = (0..n).try_for_each(|_| record(&mut game, &s, &on));
            game.map_or(Ok(()), Session::close).and(r)
        };
        println!("\nrecorded in {:.1} s: {r:?}", t.elapsed().as_secs_f64());
        r.unwrap();
    }
}
