// CS:GO tab: a CS2 demo moment that turns into CS:GO in the middle of the clip, on every kill, or is shown in both.
// The moment is recorded in CS2, replayed by bots on a local CS:GO server and recorded there with the
// same camera; the transition then takes the CS2 picture apart and builds the CS:GO one in its place.
// Order: the track -> scripts/csgo.cjs (demo data) -> timing and beat (plan of the clip) -> cs2side -> csgoside -> clipforge_transition -> mp4 in the clips folder.
use crate::music::Track;
use crate::skincat::Choice;
pub use clipforge_transition::Style;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use timing::{Cut, Moment, Turns};

pub mod beat;
pub mod cs2side;
pub mod csgoside;
pub mod install;
pub mod looks;
mod screen;
pub mod timing;

/// Where the picture of the recording game is on the screen, while the player looks at it
pub use screen::place_now as on_screen;

pub(crate) static CANCEL: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);

/// The clip is planned at this frame rate, and the video has as many or a multiple of it
pub const FPS: u32 = 60;
pub const RATES: [u32; 2] = [60, 120];
/// Seconds before the first and after the last kill
const BEFORE: f64 = 6.0;
const AFTER: f64 = 3.5;
/// Ticks between the end of the clip and the player's death, or the scoreboard
const DEATH: i64 = 4;
/// Frames at 60 fps recorded around the transition with depth and separate layers
pub const MARGIN: usize = 10;
/// Loudness of the games next to music
const GAME: f32 = 0.75;
/// Free space at 1440x1080 and 60 fps, GB: for the transition with its layers, and for every 15 s of the clip. A clip of
/// 66 s took 11 GB, 4 of them for the transition
const NEED_GB: (f64, f64) = (6.0, 4.0);
/// For 15 s when both games record the whole clip. A game's finished frames are 3 GB (1.1 GB measured for 780 frames at
/// 960x720), depth and layers up to 4 GB more, and the unfinished ones are there twice as well: double, not measured
const NEED_GB_BOTH: f64 = 20.0;

/// Seconds of work: for every step, then for a second of the clip in CS2, for one that is seen there, for the pictures
/// and the HUD of one that is seen in CS:GO, and for the video. Only the shares of the progress bar come from it
const COST: (f64, f64, f64, f64, f64, f64) = (8.0, 1.2, 3.0, 4.0, 1.0, 0.5);

/// Maps that exist in both games. `same` is false where the CS2 version differs a lot
pub const MAPS: [(&str, &str, bool); 9] = [
    ("de_dust2", "Dust2", true),
    ("de_mirage", "Mirage", true),
    ("de_nuke", "Nuke", true),
    ("de_ancient", "Ancient", true),
    ("de_anubis", "Anubis", true),
    ("de_vertigo", "Vertigo", true),
    ("de_inferno", "Inferno", false),
    ("de_overpass", "Overpass", false),
    ("de_train", "Train", false),
];

/// What is recorded in one go: a picked moment, or a part of it between two dead times
#[derive(Debug, Clone, PartialEq)]
struct Piece {
    /// number of the moment, and of the first kill of this part in it
    moment: usize,
    first: usize,
    /// ticks, as all of these
    kills: Vec<i64>,
    from: i64,
    to: i64,
}

impl Piece {
    fn secs(&self) -> f64 {
        (self.to - self.from) as f64 / crate::demo::TICKRATE
    }

    /// In frames, without a death
    fn plan(&self) -> Moment {
        let frames = |t: i64| t as f64 / crate::demo::TICKRATE * FPS as f64;
        Moment { kills: self.kills.iter().map(|t| frames(t - self.from)).collect(), frames: frames(self.to - self.from) as usize }
    }
}

/// The parts of the clip in their order, from the kill ticks of the picked moments. `cut`: without the dead time
/// between kills that are far apart. None: a moment has no kills
fn pieces(moments: &[Vec<i64>], cut: bool) -> Option<Vec<Piece>> {
    let tick = crate::demo::TICKRATE;
    let mut all = Vec::new();
    for (moment, kills) in moments.iter().enumerate() {
        let mut from = (kills.iter().min()? - (BEFORE * tick) as i64).max(1);
        let to = kills.iter().max()? + (AFTER * tick) as i64;
        let mut first = 0;
        for (i, k) in kills.windows(2).enumerate().filter(|_| cut) {
            let Some((end, next)) = crate::clip::dead_time(k[0], k[1]) else { continue };
            all.push(Piece { moment, first, kills: kills[first..=i].to_vec(), from, to: end });
            (first, from) = (i + 1, next);
        }
        all.push(Piece { moment, first, kills: kills[first..].to_vec(), from, to });
    }
    Some(all).filter(|v| !v.is_empty())
}

/// Where a part ends: before the player's death, and before the scoreboard that CS2 shows at the end of a half
fn last_tick(p: &Piece, death: Option<i64>, board: Option<i64>) -> i64 {
    let board = board.filter(|b| p.kills.iter().all(|k| k + DEATH < *b));
    [death, board].into_iter().flatten().fold(p.to, |to, t| to.min(t - DEATH))
}

/// Length of a moment with these kills in the clip, seconds
pub fn length(ticks: &[i64], cut: bool) -> f64 {
    pieces(&[ticks.to_vec()], cut).map_or(0.0, |p| p.iter().map(Piece::secs).sum())
}

/// What the timing gets from the settings
fn wish(p: &[Piece], play: Play, freeze: bool, styles: &[Option<Style>], turns: &Turns) -> timing::Wish {
    let moments = p.last().map_or(0, |p| p.moment + 1);
    let turns = match turns {
        // one for every moment, not for every part
        Turns::Auto if p.len() > moments => Turns::Count(moments),
        Turns::Kills(v) => {
            let own = |(m, k): &timing::At| {
                let here = |p: &Piece| Some(k.checked_sub(p.first)?).filter(|k| p.moment == *m && *k < p.kills.len());
                p.iter().enumerate().find_map(|(i, p)| Some((i, here(p)?)))
            };
            Turns::Kills(v.iter().filter_map(own).collect())
        }
        t => t.clone(),
    };
    // the same moment gets the same transitions, another one gets others
    timing::Wish { play, freeze, turns, styles: styles.to_vec(), seed: p.iter().flat_map(|p| &p.kills).min().map_or(0, |t| *t as u64) }
}

/// The parts of a clip as they are without a death, and the plan of its switches
fn outlook(moments: &[Vec<i64>], turns: &Turns, c: &Cfg) -> Option<(Vec<Piece>, Vec<Moment>, Option<Vec<Cut>>)> {
    let p = pieces(moments, c.cut_gaps)?;
    let m: Vec<Moment> = p.iter().map(Piece::plan).collect();
    let cuts = (c.mode != Mode::Csgo).then(|| timing::plan(&m, &wish(&p, c.play, c.freeze, &c.styles, turns))).flatten();
    Some((p, m, cuts))
}

/// The kills on which the clip changes the game, for showing them before the render. `true`: over before that kill
pub fn chain(moments: &[Vec<i64>], turns: &Turns, c: &Cfg) -> Vec<(timing::At, bool)> {
    let Some((p, m, Some(cuts))) = outlook(moments, turns, c) else { return Vec::new() };
    timing::chain(&m, &cuts).into_iter().map(|((i, k), before)| ((p[i].moment, p[i].first + k), before)).collect()
}

/// The transitions of these switches, as the render will make them
pub fn looks_of(moments: &[Vec<i64>], turns: &Turns, c: &Cfg) -> Vec<Style> {
    let Some((_, _, Some(cuts))) = outlook(moments, turns, c) else { return Vec::new() };
    cuts.iter().flat_map(|c| &c.switches).map(|s| s.style).collect()
}

/// The track with a shot on every kill as it will be in the clip, for listening before the render. The render may
/// differ when the player dies right after the last kill: the clip is shorter then
pub fn preview(moments: &[Vec<i64>], turns: &Turns, c: &Cfg, pcm: &[i16], rhythm: &crate::music::analysis::Analysis) -> Result<(Vec<i16>, beat::Beats), String> {
    let (_, m, cuts) = outlook(moments, turns, c).ok_or(t!("there are no kills in this moment"))?;
    let cuts = cuts.unwrap_or(vec![Cut::default(); m.len()]);
    let (all, mut cut) = timing::whole(&m, &cuts);
    Ok(beat::preview(pcm, rhythm, &all.kills, all.frames, &mut cut, c.music_vol))
}

/// Which game the clip shows
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// starts in CS2, turns into CS:GO
    #[default]
    ToCsgo,
    /// starts in CS:GO, turns into CS2
    ToCs2,
    /// CS:GO from start to end, without a transition
    Csgo,
}

/// How the two games take turns
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Play {
    /// one switch in the clip, or as many as were chosen
    #[default]
    One,
    /// a switch on every kill
    Every,
    /// both at the same time, on the two sides of a line that turns
    Split,
}

/// Recording sizes: 4:3 is stretched to 16:9 in the video
pub const SIZES: [(u32, u32); 6] = [(960, 720), (1280, 960), (1440, 1080), (1280, 720), (1600, 900), (1920, 1080)];

/// Size of the finished video
pub fn out_size((w, h): (u32, u32)) -> (u32, u32) {
    if w * 3 != h * 4 { (w, h) } else if h <= 720 { (1280, 720) } else { (1920, 1080) }
}

/// One recording: what the two game sides and the transition need to know
#[derive(Debug, Clone)]
pub struct Shot {
    pub demo: String,
    pub steamid: String,
    pub map: String,
    /// demo ticks, first and one past the last
    pub from: i64,
    pub to: i64,
    /// frames per second, one of RATES
    pub fps: u32,
    /// frames of the clip
    pub frames: usize,
    /// the player's kills, in frames from the clip start
    pub kills: Vec<f64>,
    pub mode: Mode,
    pub play: Play,
    /// Switches between the games, first and last recorded frame of each, in their order: these are sharp and have layers.
    /// The game that is seen changes with every one. Empty for Mode::Csgo and Play::Split
    pub windows: Vec<(usize, usize)>,
    pub width: u32,
    pub height: u32,
    /// high video settings and MSAA for this recording only
    pub hq: bool,
    /// motion blur: exposure in frames, 0 is off, 1 is a full frame, 3 is very strong
    pub blur: f32,
    /// work folder: data/ from scripts/csgo.cjs, cs2/ and csgo/ with the recorded frames
    pub dir: PathBuf,
    pub cs2: PathBuf,
    pub csgo: PathBuf,
    pub hlae: PathBuf,
    pub ffmpeg: PathBuf,
}

impl Shot {
    /// How many times 60 frames the video has in a second
    pub fn times(&self) -> usize {
        (self.fps / FPS).max(1) as usize
    }

    /// The game is in the clip
    pub fn has(&self, csgo: bool) -> bool {
        match self.mode {
            Mode::Csgo => csgo,
            // a moment of a longer clip may have no switch
            m => self.play == Play::Split || !self.windows.is_empty() || csgo == (m == Mode::ToCs2),
        }
    }

    /// Whether a frame is seen in this game (in both of them during a switch)
    pub fn seen(&self, csgo: bool, k: usize) -> bool {
        if self.mode == Mode::Csgo || self.play == Play::Split {
            return self.has(csgo);
        }
        if self.windows.iter().any(|w| (w.0..=w.1).contains(&k)) {
            return true;
        }
        let first = (self.mode == Mode::ToCs2) == csgo;
        first == self.windows.iter().filter(|w| w.1 < k).count().is_multiple_of(2)
    }

    /// Whether a frame is sharp: a switch blurs its own frames
    pub fn sharp(&self, k: usize) -> bool {
        self.windows.iter().any(|w| (w.0..=w.1).contains(&k))
    }

    /// Whether a frame needs depth and separate layers: the switches and a few frames around them
    pub fn layered(&self, k: usize) -> bool {
        self.windows.iter().any(|w| k + MARGIN * self.times() >= w.0 && k <= w.1 + MARGIN * self.times())
    }
}

/// Progress inside one step
pub type Step<'a> = &'a (dyn Fn(u64, u64) + Sync);

/// Where the weapon is on the screen, the same names in both games. CS2 shows it as its own settings say, and the CS:GO
/// side takes them over from data/viewmodel.txt
const VIEWMODEL: [&str; 4] = ["viewmodel_fov", "viewmodel_offset_x", "viewmodel_offset_y", "viewmodel_offset_z"];

pub(crate) fn stopped() -> Result<(), String> {
    if CANCEL.load(Ordering::SeqCst) { Err(t!("Stopped").into()) } else { Ok(()) }
}

/// The demo of a moment and the player it shows
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub demo: String,
    pub steamid: String,
    pub map: String,
    /// skins of the player that differ from the demo
    pub skins: Choice,
}

impl Source {
    /// Name for files of this demo and player: ticks of two demos may be the same
    fn tag(&self) -> String {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        (self.demo.to_lowercase(), &self.steamid).hash(&mut h);
        format!("{:08x}", h.finish() as u32)
    }
}

/// A moment of the clip
#[derive(Debug, Clone, Default)]
pub struct Pick {
    pub source: Source,
    /// its kill ticks
    pub kills: Vec<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct Job {
    /// the moments of the clip in their order, from one demo or from several
    pub moments: Vec<Pick>,
    /// the dead time between kills that are far apart is left out
    pub cut_gaps: bool,
    pub mode: Mode,
    /// recorded picture, one of SIZES
    pub size: (u32, u32),
    /// one of RATES
    pub fps: u32,
    pub play: Play,
    /// the time stands still on the kill while the games change
    pub freeze: bool,
    /// transitions of the switches in their order; None: different ones
    pub styles: Vec<Option<Style>>,
    /// where the games change, for Play::One
    pub turns: Turns,
    /// the changes and kills are put on its beats
    pub music: Option<Track>,
    /// 0..1
    pub music_vol: f32,
    pub hq: bool,
    /// exposure in 60ths of a second
    pub blur: f32,
    /// the weapon is on the right side even if the player holds it in the left hand
    pub right_hand: bool,
    pub cs2: String,
    pub csgo: String,
    pub hlae: String,
    pub out: String,
}

#[derive(Debug, Clone)]
pub enum Ev {
    /// number of the moment that is recorded now, from 0, and of all
    Moment(usize, usize),
    /// what the next progress is about, as a part of the whole render: from and to, percent
    Share(f32, f32),
    Progress(&'static str, u64, u64),
    Warning(String),
    /// a line for as long as it is true, or nothing any more
    Note(Option<String>),
}

pub fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Game settings that a recording didn't get to put back (the app was closed during it). Call when the app starts
pub fn recover() {
    cs2side::recover();
    csgoside::recover();
}

pub fn running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

pub fn work_root() -> PathBuf {
    std::env::var_os("CLIPFORGE_CSGO_WORK").map(PathBuf::from).unwrap_or_else(|| {
        let c = load_cfg();
        if c.work.is_empty() { crate::util::data_dir().join("csgo_work") } else { PathBuf::from(c.work) }
    })
}

/// Free space that `secs` of the clip need for their frames, GB. `both`: both games record all of it, `switch`: the
/// games change in it
fn space((w, h): (u32, u32), secs: f64, times: usize, both: bool, switch: bool) -> f64 {
    let parts = secs / 15.0;
    let gb = if both { NEED_GB_BOTH * parts } else { NEED_GB.0 * switch as u8 as f64 + NEED_GB.1 * parts };
    (gb * (w * h) as f64 / (1440.0 * 1080.0) * times as f64).max(1.0)
}

/// Records and assembles the clip (blocking, minutes) and returns the mp4 path
pub fn render(j: Job, on: &(dyn Fn(Ev) + Sync)) -> Result<String, String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err(t!("a CS:GO render is already running").into());
    }
    CANCEL.store(false, Ordering::SeqCst);
    let res = run(j, on);
    // gigabytes of frames. After an error the finished moments stay, the same clip goes on from them (a test with
    // KEEP compares them)
    if (res.is_ok() || CANCEL.load(Ordering::SeqCst)) && !(cfg!(test) && std::env::var_os("KEEP").is_some()) { let _ = fs::remove_dir_all(work_root().join("clip")); }
    RUNNING.store(false, Ordering::SeqCst);
    res
}

/// Parts of the clip whose frames fit on the disk together, `gb` is what each of them needs: they are recorded in one go
fn batches(order: &[usize], gb: &[f64], free: f64) -> Vec<Vec<usize>> {
    let mut all: Vec<Vec<usize>> = Vec::new();
    let mut sum = f64::MAX;
    for &i in order {
        sum += gb[i];
        match all.last_mut().filter(|_| sum <= free) {
            Some(b) => b.push(i),
            None => {
                all.push(vec![i]);
                sum = gb[i];
            }
        }
    }
    all
}

/// Steps of a render, the number is that of the part. The files of all parts of a batch count together
#[derive(Debug, Clone, Copy, PartialEq)]
enum Work {
    Cs2(usize),
    Picture(usize),
    Hud(usize),
    Join(usize),
}

/// From where to where a step goes, percent of the whole render
fn share(steps: &[(Work, f64)], w: Work) -> (f32, f32) {
    let all: f64 = steps.iter().map(|s| s.1).sum::<f64>().max(1.0);
    let i = steps.iter().position(|s| s.0 == w).unwrap_or(steps.len());
    let from: f64 = steps[..i].iter().map(|s| s.1).sum();
    let at = |v: f64| (4.0 + 95.0 * v / all) as f32;
    (at(from), at(from + steps.get(i).map_or(0.0, |s| s.1)))
}

/// A part on its way into the clip
struct Part {
    /// number of the picked moment
    moment: usize,
    /// of its demo and player
    tag: String,
    from: i64,
    to: i64,
    /// its last tick without a death
    end: i64,
    dir: PathBuf,
    plan: Moment,
}

/// Size of everything in a folder
fn size_of(dir: &std::path::Path) -> u64 {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|e| match e.metadata() {
        Ok(m) if m.is_dir() => size_of(&e.path()),
        Ok(m) => m.len(),
        Err(_) => 0,
    }).sum()
}

/// What an unfinished render left of the parts with these names: everything else goes
fn tidy(dir: &std::path::Path, parts: &[String]) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
        if parts.iter().any(|p| name == *p || name == format!("{p}.mov")) { continue; }
        let _ = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
    }
}

/// Keeps the frames and the finished video of a moment only if they were made for exactly the same picture
fn same_or_clean(moment: &std::path::Path, piece: &std::path::Path, key: &str) -> Result<(), String> {
    let file = moment.join("key.txt");
    if fs::read_to_string(&file).is_ok_and(|k| k == key) { return Ok(()); }
    let _ = fs::remove_file(piece);
    let _ = fs::remove_file(moment.join(CS2_DONE));
    for d in ["cs2", "csgo"] { let _ = fs::remove_dir_all(moment.join(d)); }
    fs::write(&file, key).map_err(|e| format!("{}: {e}", file.display()))
}

/// Order of the recording: every change of the demo starts CS2 again, every change of the map CS:GO. Parts with CS2 come
/// first: from them CS:GO learns where the weapon is, also for a part without CS2
fn order(shots: &[Shot]) -> Vec<usize> {
    let first = |is: &dyn Fn(&Shot) -> bool| shots.iter().position(is);
    let mut order: Vec<usize> = (0..shots.len()).collect();
    order.sort_by_key(|i| {
        let s = &shots[*i];
        (s.mode == Mode::Csgo, first(&|o| o.map == s.map), first(&|o| o.demo == s.demo))
    });
    order
}

/// Lies in the folder of a moment when CS2 has recorded all of it
const CS2_DONE: &str = "cs2.done";

fn run(j: Job, on: &(dyn Fn(Ev) + Sync)) -> Result<String, String> {
    let mode = j.mode;
    if crate::util::process_running("cs2.exe") || crate::util::process_running("csgo.exe") {
        return Err(t!("close CS2 and CS:GO first: the clip is recorded in both games").into());
    }
    install::update(&j.csgo);
    screen::begin();
    if let Some(m) = j.moments.iter().find(|m| !std::path::Path::new(&m.source.demo).exists()) {
        return Err(t!("{file}: file not found", file = m.source.demo));
    }
    let kills: Vec<Vec<i64>> = j.moments.iter().map(|m| m.kills.clone()).collect();
    let all = pieces(&kills, j.cut_gaps).ok_or(t!("there are no kills in this moment"))?;
    let source = |moment: usize| &j.moments[moment].source;
    let name = |p: &Piece| format!("{}_{}", source(p.moment).tag(), p.from);
    let tick = crate::demo::TICKRATE;

    let ffmpeg = crate::ffmpeg::find(&j.hlae).ok_or(t!("no ffmpeg: set up HLAE in Settings"))?;
    // before the games start: without the track there's no point in recording for it
    let song = match &j.music {
        Some(t) => {
            on(Ev::Progress("music", 0, 0));
            let song = beat::song(t, &ffmpeg, &CANCEL);
            stopped()?;
            Some(song?)
        }
        None => None,
    };

    let dir = work_root().join("clip");
    // a test goes on with the recording of CS2 that is there
    let resume = cfg!(test) && std::env::var_os("CSGO_RESUME").is_some();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    tidy(&dir, &all.iter().map(name).collect::<Vec<_>>());
    let (width, height) = j.size;
    let fps = if RATES.contains(&j.fps) { j.fps } else { FPS };
    let times = (fps / FPS) as usize;
    // at least one part has to fit, see `batches`
    let need = all.iter().map(|p| space((width, height), p.secs(), times, mode != Mode::Csgo && j.play != Play::One, mode != Mode::Csgo)).fold(0.0, f64::max);
    // the frames that are there already are a part of it
    let kept = size_of(&dir) as f64 / 1e9;
    if let Some(free) = crate::system::free_bytes(&dir).map(|b| b as f64 / 1e9 + kept).filter(|f| *f < need) {
        return Err(t!("the clip needs about {need} GB for its frames, only {free} GB is free", need = need.ceil(), free = format!("{free:.1}")));
    }
    on(Ev::Progress("export", 0, 0));
    // reading the demo takes seconds and a lot of memory: a few at a time
    let ready = AtomicU64::new(0);
    let export = |p: &Piece| -> Result<[Option<i64>; 2], String> {
        stopped()?;
        let (dir, from) = (dir.join(name(p)), source(p.moment));
        let data = dir.join("data").display().to_string();
        let scan = {
            let (demo, id, range) = (from.demo.clone(), from.steamid.clone(), (p.from as u32, p.to as u32));
            std::thread::spawn(move || crate::skins::scan_items(demo, id, vec![range]))
        };
        let said = crate::node::run("csgo.cjs", &[&from.demo, &from.steamid, &p.from.to_string(), &p.to.to_string(), &data])?;
        let scan = scan.join().map_err(|_| t!("could not read the skins of the demo"))??;
        looks::write(&dir.join("data"), &scan, &from.skins)?;
        on(Ev::Progress("export", ready.fetch_add(1, Ordering::SeqCst) + 1, all.len() as u64));
        let said: serde_json::Value = serde_json::from_str(said.trim()).unwrap_or_default();
        Ok(["death", "board"].map(|k| said[k].as_i64()))
    };
    let readers = rayon::ThreadPoolBuilder::new().num_threads(3).build().map_err(|e| e.to_string())?;
    let ends: Vec<[Option<i64>; 2]> = readers.install(|| all.par_iter().map(export).collect::<Result<_, String>>())?;
    stopped()?;
    let rounds = j.moments.len();
    let (mut parts, mut used, mut dead) = (Vec::new(), Vec::new(), None);
    for (p, [death, board]) in all.into_iter().zip(ends) {
        // nothing to see after the player's death, only a grenade may still kill
        if dead == Some(p.moment) { continue; }
        // a dead player has no view of their own, so the clip ends right before the death
        let to = last_tick(&p, death, board);
        if death.is_some() { dead = Some(p.moment); }
        let frames = ((to - p.from).max(0) as f64 / tick * FPS as f64) as usize;
        let kills: Vec<f64> = p.plan().kills.into_iter().filter(|k| *k < frames as f64).collect();
        if kills.is_empty() && p.first > 0 { continue; }
        if rounds > 1 && kills.is_empty() {
            return Err(t!("moment {n} is too short: the player dies before the kill", n = p.moment + 1));
        }
        parts.push(Part { moment: p.moment, tag: source(p.moment).tag(), from: p.from, to, end: p.to, dir: dir.join(name(&p)), plan: Moment { kills, frames } });
        used.push(p);
    }
    let several = parts.len() > 1;
    let wish = wish(&used, j.play, j.freeze, &j.styles, &j.turns);
    let moments: Vec<Moment> = parts.iter().map(|p| p.plan.clone()).collect();
    let mut cuts = vec![Cut::default(); moments.len()];
    if mode != Mode::Csgo {
        cuts = timing::plan(&moments, &wish).ok_or(t!("the player dies too soon after the kill, there is no time for the switch to CS:GO"))?;
    }
    let (all, mut cut) = timing::whole(&moments, &cuts);
    let beats = song.as_ref().map(|s| beat::fit(&s.rhythm, &all.kills, all.frames, &mut cut));
    if let Some(b) = &beats {
        log::info!("csgo: the track goes from {:.2} s, {} of {} on a beat, drop {:?}, {:?}", b.offset, b.met(), b.hits.len(), b.drop, b.hits);
    }
    timing::lengths(&cut, &mut cuts);
    if several {
        log::info!("csgo: {} moments, the games change at {:?}", moments.len(), timing::chain(&moments, &cuts));
    }
    // what CS2 plays for every part: the demo, or a copy with other skins or the weapon in the other hand
    let mut demos: Vec<String> = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if let Some(k) = parts[..i].iter().position(|o| o.tag == p.tag) {
            demos.push(demos[k].clone());
            continue;
        }
        let (from, mine) = (source(p.moment), || parts[i..].iter().filter(|o| o.tag == p.tag));
        let mut turn = false;
        for p in mine().filter(|_| j.right_hand) {
            turn |= right_hand(&p.dir.join("data/clip.txt"))?;
        }
        let mut demo = from.demo.clone();
        if !resume && mode != Mode::Csgo && (turn || !from.skins.is_empty()) {
            let painted = dir.join(format!("{}.dem", p.tag)).display().to_string();
            let ranges = mine().map(|p| (p.from as u32, p.end as u32)).collect();
            let r = crate::skins::Rewrite { steamid: from.steamid.clone(), ranges, plan: (!from.skins.is_empty()).then(|| from.skins.plan()), right_hand: turn, ..Default::default() };
            crate::skins::rewrite_demo(demo, painted.clone(), r)?;
            demo = painted;
            stopped()?;
        }
        demos.push(demo);
    }
    let game = install::find(&j.csgo).ok_or(t!("CS:GO not found"))?;
    // which game a moment begins in depends on the switches before it
    let mut before = 0;
    let shots: Vec<Shot> = parts.iter().zip(&cuts).zip(demos).map(|((p, c), demo)| {
        let own = own_mode(mode, before);
        before += c.switches.len();
        Shot {
            demo,
            steamid: source(p.moment).steamid.clone(),
            map: source(p.moment).map.clone(),
            from: p.from,
            to: p.to,
            fps,
            frames: p.plan.frames * times,
            kills: p.plan.kills.iter().map(|k| k * times as f64).collect(),
            // nothing of CS2 in it: the way without that game
            mode: if own == Mode::ToCs2 && c.switches.is_empty() && c.split.is_none() { Mode::Csgo } else { own },
            play: j.play,
            windows: c.clone().finer(times).windows(),
            width,
            height,
            hq: j.hq,
            blur: j.blur * times as f32,
            cs2: j.cs2.clone().into(),
            csgo: game.clone(),
            hlae: j.hlae.clone().into(),
            ffmpeg: ffmpeg.clone(),
            dir: p.dir.clone(),
        }
    }).collect();
    let track = dir.join("track.wav");
    let music = match (&song, &beats) {
        (Some(song), Some(b)) => {
            let (mut fired, mut start) = (Vec::new(), 0);
            for s in &shots {
                fired.extend(beat::shots(&s.dir.join("data"), fps as f64).into_iter().filter(|k| *k < s.frames as f64).map(|k| k + start as f64));
                start += s.frames;
            }
            let kills: Vec<f64> = all.kills.iter().map(|k| k * times as f64).collect();
            beat::write(&track, song, b, &cut.finer(times), (&kills, &fired, fps), j.music_vol)?;
            Some(track.as_path())
        }
        _ => None,
    };

    let out_dir = PathBuf::from(&j.out);
    fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let out = out_dir.join(format!("csgo_{}.mp4", crate::job::stamp()));
    let mut order = order(&shots);
    let with_cs2 = order[0];
    let piece = |i: usize| dir.join(format!("{}_{}.mov", parts[i].tag, parts[i].from));
    for (i, s) in shots.iter().enumerate() {
        let cut = cuts[i].clone().finer(times);
        same_or_clean(&s.dir, &piece(i), &format!("{} {s:?} {cut:?} {:?} {} {}", env!("CARGO_PKG_VERSION"), source(parts[i].moment).skins, j.right_hand, j.music.is_some()))?;
    }
    order.retain(|i| !(several && piece(*i).exists()));
    log::info!("csgo: {} of {} parts to record", order.len(), shots.len());
    let secs = |i: usize| shots[i].frames as f64 / fps as f64;
    // seconds of the clip in one of the games
    let seen = |i: usize, csgo: bool| (0..shots[i].frames).filter(|k| shots[i].seen(csgo, *k)).count() as f64 / fps as f64;
    let gb: Vec<f64> = (0..shots.len()).map(|i| space((width, height), secs(i), times, j.play == Play::Split || shots[i].windows.len() > 1, !shots[i].windows.is_empty())).collect();
    let free = crate::system::free_bytes(&dir).map_or(f64::MAX, |b| b as f64 / 1e9);
    let batches = batches(&order, &gb, free);
    // about how long the steps take, from measured renders
    let steps: Vec<(Work, f64)> = batches.iter().enumerate().flat_map(|(n, b)| {
        let of = |f: &dyn Fn(usize) -> Option<(Work, f64)>| b.iter().filter_map(|i| f(*i)).collect::<Vec<_>>();
        let games = |i: &usize| shots[*i].has(true);
        let mut v = of(&|i| (shots[i].mode != Mode::Csgo).then(|| (Work::Cs2(i), COST.0 + COST.1 * secs(i) + COST.2 * seen(i, false))));
        v.extend(of(&|i| games(&i).then(|| (Work::Picture(i), COST.0 + COST.3 * seen(i, true)))));
        v.extend(of(&|i| games(&i).then(|| (Work::Hud(i), COST.0 + COST.4 * seen(i, true)))));
        v.push((Work::Join(n), COST.0 + COST.5 * b.last().map_or(0.0, |i| secs(*i))));
        v
    }).collect();
    let step = |w: Work, i: usize| {
        let (from, to) = share(&steps, w);
        on(Ev::Moment(parts[i].moment, rounds));
        on(Ev::Share(from, to));
    };
    // a part that doesn't work out must not cost the others: they are recorded all the same and stay for the next try
    let failed: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());
    let fail = |i: usize, e: String| {
        log::error!("csgo: part {}: {e}", i + 1);
        let _ = fs::remove_dir_all(shots[i].dir.join("csgo"));
        if crate::system::free_bytes(&dir).is_some_and(|b| (b as f64 / 1e9) < need) {
            let _ = fs::remove_file(shots[i].dir.join(CS2_DONE));
            let _ = fs::remove_dir_all(shots[i].dir.join("cs2"));
        }
        failed.lock().unwrap().push((i, e));
    };
    let keep = cfg!(test) && std::env::var_os("KEEP").is_some();
    let game = if j.music.is_some() { GAME } else { 1.0 };
    let video = |i: usize, on: Step| -> Result<(), String> {
        let s = &shots[i];
        // a video counts once it has its name
        let to = if several { s.dir.join("piece.mov") } else { out.clone() };
        join(s, cuts[i].clone().finer(times), music.filter(|_| !several), game, &j.hlae, &to, on)?;
        // room for the frames of the next ones; the few files of its data are needed no more
        if several {
            fs::rename(&to, piece(i)).map_err(|e| format!("{}: {e}", to.display()))?;
            for d in ["cs2", "csgo"] { if !keep { let _ = fs::remove_dir_all(s.dir.join(d)); } }
        }
        Ok(())
    };
    for (n, batch) in batches.iter().enumerate() {
        let mut open = None;
        for &i in batch {
            let s = &shots[i];
            stopped()?;
            let recorded = s.dir.join(CS2_DONE);
            let res = if resume || recorded.exists() {
                log::info!("the recording of CS2 is taken as it is");
                Ok(())
            } else if s.mode != Mode::Csgo {
                step(Work::Cs2(i), i);
                cs2side::record(&mut open, s, &|d, t| on(Ev::Progress("cs2", d, t))).and_then(|_| fs::write(&recorded, "").map_err(|e| e.to_string()))
            } else {
                // the weapon stands where this PC's player has it, the crosshair is of the demo's player
                let same = shots[with_cs2].steamid == s.steamid;
                for f in ["viewmodel.txt", "crosshair.json"].into_iter().take(1 + same as usize) {
                    let (from, to) = (shots[with_cs2].dir.join("data").join(f), s.dir.join("data").join(f));
                    if from.exists() && !to.exists() { let _ = fs::copy(from, to); }
                }
                cs2side::without_game(s)
            };
            stopped()?;
            if let Err(e) = res { fail(i, e); }
        }
        if let Some(open) = open && let Err(e) = open.close() {
            stopped()?;
            log::warn!("cs2: {e}");
        }

        let lost = |i: &usize| failed.lock().unwrap().iter().any(|f| f.0 == *i);
        let (games, only): (Vec<usize>, Vec<usize>) = batch.iter().filter(|i| !lost(i)).partition(|i| shots[**i].has(true));
        let list: Vec<&Shot> = games.iter().map(|i| &shots[*i]).collect();
        let frames = batch.iter().map(|i| shots[*i].frames as u64).sum::<u64>();
        // the videos are made while the games record, only what is left behind that is shown
        let (over, joined) = (AtomicBool::new(games.is_empty()), AtomicU64::new(0));
        let finish = |i: usize, res: Result<(), String>| {
            let mine = shots[i].frames as u64;
            let shown = AtomicBool::new(false);
            let progress = |d: u64, t: u64| {
                if !over.load(Ordering::SeqCst) { return; }
                if !shown.swap(true, Ordering::SeqCst) { step(Work::Join(n), i); }
                on(Ev::Progress("join", (joined.load(Ordering::SeqCst) + mine * d.min(t) / t.max(1)).min(frames), frames));
            };
            let res = res.and_then(|_| stopped()).and_then(|_| video(i, &progress));
            joined.fetch_add(mine, Ordering::SeqCst);
            if let Err(e) = res && stopped().is_ok() { fail(i, e); }
        };
        std::thread::scope(|sc| {
            sc.spawn(|| only.iter().for_each(|i| finish(*i, Ok(()))));
            let last = Mutex::new(None);
            let pass = |k: usize, picture: bool, d: u64| {
                let w = if picture { Work::Picture(games[k]) } else { Work::Hud(games[k]) };
                if last.lock().unwrap().replace(w) != Some(w) { step(w, games[k]); }
                on(Ev::Progress("csgo", d, 100));
            };
            csgoside::record(&list, &pass, &|n| on(Ev::Note(n)), &|k, res| finish(games[k], res), &over)
        })?;
        stopped()?;
    }
    let mut failed = failed.into_inner().unwrap();
    failed.sort_by_key(|f| f.0);
    let mut failed: Vec<String> = failed.into_iter().map(|(i, e)| if rounds > 1 { t!("Moment {n}: {e}", n = parts[i].moment + 1, e) } else { e }).collect();
    failed.dedup();
    if !failed.is_empty() {
        return Err(format!("{}. {}", failed.join(". "), t!("What is recorded already is kept: start the same clip again and it goes on from there")));
    }
    if several {
        on(Ev::Progress("glue", 0, 0));
        glue(&ffmpeg, &dir, &(0..shots.len()).map(piece).collect::<Vec<_>>(), music, &out)?;
    }
    on(Ev::Progress("done", 1, 1));
    Ok(out.display().to_string())
}

/// Where a moment starts after so many switches
fn own_mode(mode: Mode, before: usize) -> Mode {
    match mode {
        Mode::ToCsgo if before % 2 == 1 => Mode::ToCs2,
        Mode::ToCs2 if before % 2 == 1 => Mode::ToCsgo,
        m => m,
    }
}

/// Puts the finished moments behind each other: the pictures stay as they are, the sound gets the track and is packed
fn glue(ffmpeg: &std::path::Path, dir: &std::path::Path, pieces: &[PathBuf], music: Option<&std::path::Path>, out: &std::path::Path) -> Result<(), String> {
    let list = dir.join("list.txt");
    // the names are ours: next to the list, without anything to escape
    let names: String = pieces.iter().filter_map(|p| p.file_name()).map(|n| format!("file '{}'\n", n.to_string_lossy())).collect();
    fs::write(&list, names).map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "concat", "-i"]).arg(&list);
    if let Some(m) = music {
        cmd.arg("-i").arg(m).args(["-filter_complex", "[0:a][1:a]amix=inputs=2:duration=first:normalize=0,alimiter=limit=0.9:level=disabled[a]", "-map", "0:v", "-map", "[a]"]);
    } else {
        cmd.args(["-map", "0:v", "-map", "0:a"]);
    }
    cmd.args(["-c:v", "copy", "-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"]).arg(out);
    crate::util::no_window(&mut cmd);
    let r = cmd.output().map_err(|e| format!("ffmpeg: {e}"))?;
    if r.status.success() { return Ok(()); }
    let _ = fs::remove_file(out);
    Err(format!("ffmpeg: {}", String::from_utf8_lossy(&r.stderr).lines().last().unwrap_or("?")))
}

/// Puts the weapon into the right hand in the exported data. False: it was there all the time
fn right_hand(clip: &std::path::Path) -> Result<bool, String> {
    let bad = |e: std::io::Error| format!("{}: {e}", clip.display());
    let text = fs::read_to_string(clip).map_err(bad)?;
    let left = |l: &str| l.starts_with("hand ") && l.ends_with(" 0");
    if !text.lines().any(left) {
        return Ok(false);
    }
    let mut out = String::from("hand 0 1\n");
    text.lines().filter(|l| !l.starts_with("hand ")).for_each(|l| out.extend([l, "\n"]));
    fs::write(clip, out).map_err(bad)?;
    Ok(true)
}

/// Joins the two recordings with the transitions into the final video. `music`: a finished track as long as the video,
/// `game`: loudness of the games
fn join(s: &Shot, cut: Cut, music: Option<&std::path::Path>, game: f32, hlae: &str, out: &std::path::Path, on: Step) -> Result<(), String> {
    let enc = crate::ffmpeg::detect_gpu_encoder(hlae);
    let encoder = crate::ffmpeg::codec_args(enc.as_deref(), if s.height > 720 { 16 } else { 19 });
    let size = out_size((s.width, s.height));
    if cut == Cut::default() {
        return encode(s, music, game, size, &encoder, out, on);
    }
    let args = clipforge_transition::Args {
        cs2: s.dir.join("cs2"),
        csgo: s.dir.join("csgo"),
        data: s.dir.join("data"),
        out: out.into(),
        ffmpeg: s.ffmpeg.clone(),
        frames: s.frames,
        fps: s.fps as f32,
        switches: cut.switches,
        split: cut.split,
        out_size: size,
        blur: s.blur,
        encoder,
        reverse: s.mode == Mode::ToCs2,
        game,
        music: music.map(PathBuf::from),
    };
    let res = clipforge_transition::run(&args, on, &CANCEL);
    if res.is_err() {
        // half a video is no clip
        let _ = fs::remove_file(out);
    }
    stopped()?;
    res
}

/// The video from one game: its finished frames and its sound
fn encode(s: &Shot, music: Option<&std::path::Path>, game: f32, (w, h): (u32, u32), encoder: &[String], out: &std::path::Path, on: Step) -> Result<(), String> {
    use std::io::{BufRead, Read};
    let dir = s.dir.join(if s.has(true) { "csgo" } else { "cs2" });
    let fps = s.fps.to_string();
    let scale = format!("scale={w}:{h}:flags=lanczos:out_color_matrix=bt709:out_range=tv,setsar=1,format=yuv420p");
    let mut cmd = std::process::Command::new(&s.ffmpeg);
    cmd.args(["-v", "error", "-y", "-progress", "pipe:1", "-framerate", &fps, "-i"]).arg(dir.join("hud").join("%05d.png"));
    cmd.arg("-i").arg(dir.join("audio.wav"));
    let own = format!("[1:a]aresample=48000,volume={game}");
    match music {
        Some(m) => cmd.arg("-i").arg(m).args(["-filter_complex", &format!("{own}[g];[g][2:a]amix=inputs=2:duration=first:normalize=0,alimiter=limit=0.9:level=disabled[a]")]),
        None => cmd.args(["-filter_complex", &format!("{own}[a]")]),
    };
    cmd.args(["-map", "0:v", "-map", "[a]", "-frames:v", &s.frames.to_string(), "-vf", &scale]);
    cmd.args(encoder).args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"]);
    cmd.args(clipforge_transition::sound_codec(out)).arg("-shortest").arg(out);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    crate::util::no_window(&mut cmd);
    let mut p = cmd.spawn().map_err(|e| format!("ffmpeg: {e}"))?;
    let lines = p.stdout.take().map(std::io::BufReader::new);
    for l in lines.into_iter().flat_map(|l| l.lines()).map_while(Result::ok) {
        if let Some(n) = l.strip_prefix("frame=").and_then(|n| n.trim().parse().ok()) {
            on(n, s.frames as u64);
        }
        if CANCEL.load(Ordering::SeqCst) {
            let _ = p.kill();
            break;
        }
    }
    let mut said = String::new();
    if let Some(mut e) = p.stderr.take() {
        let _ = e.read_to_string(&mut said);
    }
    let ok = p.wait().is_ok_and(|s| s.success());
    if !ok {
        let _ = fs::remove_file(out);
    }
    stopped()?;
    if ok { Ok(()) } else { Err(format!("ffmpeg: {}", said.lines().last().unwrap_or("?"))) }
}

/// Picks on the CS:GO tab (csgo.json)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Cfg {
    /// folder with csgo.exe, or empty to search
    pub csgo: String,
    /// folder for frames, or empty for the app data folder
    pub work: String,
    pub mode: Mode,
    pub size: (u32, u32),
    pub fps: u32,
    pub hq: bool,
    pub blur: f32,
    /// without the dead time between kills that are far apart
    pub cut_gaps: bool,
    pub play: Play,
    pub freeze: bool,
    /// transitions of the switches in their order; None or missing: different ones
    #[serde(alias = "style", deserialize_with = "known_styles")]
    pub styles: Vec<Option<Style>>,
    pub music: Option<Track>,
    pub music_vol: f32,
    pub right_hand: bool,
}

/// The styles of a settings file: there was one for all, and some don't exist any more
fn known_styles<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Option<Style>>, D::Error> {
    let one = |v| serde_json::from_value(v).ok();
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Array(v) => v.into_iter().map(one).collect(),
        serde_json::Value::Null => Vec::new(),
        v => vec![one(v)],
    })
}

impl Default for Cfg {
    fn default() -> Self {
        Cfg { csgo: String::new(), work: String::new(), mode: Mode::ToCsgo, size: (1440, 1080), fps: FPS, hq: true, blur: 2.5, cut_gaps: true, play: Play::One, freeze: false, styles: Vec::new(), music: None, music_vol: 0.7, right_hand: true }
    }
}

fn cfg_file() -> PathBuf {
    crate::util::data_dir().join("csgo.json")
}

pub fn load_cfg() -> Cfg {
    fs::read_to_string(cfg_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_cfg(c: &Cfg) {
    let p = cfg_file();
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    if let Ok(s) = serde_json::to_string_pretty(c) {
        let _ = fs::write(p, s);
    }
}

/// A moment that was picked on the CS:GO tab. It stays when another demo is opened, and when the app starts again
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Picked {
    pub demo: String,
    pub map: String,
    /// name of the player
    pub player: String,
    pub clip: crate::demo::Clip,
}

fn picked_file() -> PathBuf {
    crate::util::data_dir().join("csgo_clip.json")
}

/// The moments that were picked last, without those whose demo is gone
pub fn load_picked() -> Vec<Picked> {
    let list: Vec<Picked> = fs::read(picked_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    list.into_iter().filter(|p| std::path::Path::new(&p.demo).exists()).collect()
}

pub fn save_picked(list: &[Picked]) {
    if let Err(e) = serde_json::to_vec(list).map_err(|e| e.to_string()).and_then(|b| fs::write(picked_file(), b).map_err(|e| e.to_string())) {
        log::warn!("csgo_clip.json: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unfinished_clip_keeps_what_fits() {
        let dir = std::env::temp_dir().join("fl_csgo_resume_test");
        let _ = fs::remove_dir_all(&dir);
        let moment = dir.join("a_500");
        let piece = dir.join("a_500.mov");
        let fill = || {
            fs::create_dir_all(moment.join("cs2/hud")).unwrap();
            for f in [moment.join("cs2/hud/0.png"), moment.join(CS2_DONE), piece.clone(), dir.join("b_500.mov"), dir.join("a.dem")] { fs::write(f, "1234").unwrap(); }
            fs::create_dir_all(dir.join("b_500")).unwrap();
        };
        fill();
        same_or_clean(&moment, &piece, "a").unwrap();
        assert!(!piece.exists() && !moment.join("cs2").exists() && !moment.join(CS2_DONE).exists(), "made for something unknown");
        fill();
        assert_eq!(size_of(&dir), 5 * 4 + 1);
        same_or_clean(&moment, &piece, "a").unwrap();
        tidy(&dir, &["a_500".into(), "a_700".into()]);
        assert!(piece.exists() && moment.join("cs2/hud/0.png").exists() && moment.join(CS2_DONE).exists());
        assert!(!dir.join("b_500").exists() && !dir.join("b_500.mov").exists() && !dir.join("a.dem").exists(), "the same tick of another demo");
        same_or_clean(&moment, &piece, "b").unwrap();
        assert!(!piece.exists() && !moment.join("cs2").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn space_for_the_frames() {
        let gb = |secs, times, both| space((1440, 1080), secs, times, both, true).round();
        assert_eq!((gb(15.0, 1, false), gb(15.0, 1, true)), (10.0, 20.0));
        // took 11
        assert_eq!((gb(65.6, 1, false), gb(65.6, 2, false)), (23.0, 47.0));
    }

    #[test]
    fn dead_time_is_left_out() {
        let t = vec![130221, 130382, 130549, 130957, 132637];
        let p = pieces(&[t.clone()], true).unwrap();
        assert_eq!(p.iter().map(|p| (p.first, p.kills.len(), p.from, p.to)).collect::<Vec<_>>(), [(0, 4, 130221 - 384, 130957 + 192), (4, 1, 132637 - 320, 132637 + 224)]);
        assert_eq!(pieces(&[t.clone()], false).unwrap().len(), 1);
        // the cut is worth it only from 11 s on
        assert_eq!(pieces(&[vec![1000, 1000 + 11 * 64 - 1]], true).unwrap().len(), 1);
        assert!(pieces(&[vec![]], true).is_none() && pieces(&[], true).is_none());
        assert!((length(&t[..3], true) - 14.6).abs() < 0.1);
        assert!((length(&t, false) - length(&t, true) - (1680.0 - 512.0) / 64.0).abs() < 1e-9);
        // the clip is as long as its parts, down to a frame each
        let frames: usize = p.iter().map(|p| p.plan().frames).sum();
        assert!((length(&t, true) * 60.0 - frames as f64).abs() < 2.0);
    }

    /// The switches of a round with dead time keep the numbers of the kills in the round
    #[test]
    fn switches_know_the_kills_of_the_round() {
        let c = Cfg::default();
        let round = |from: i64| vec![from, from + 300, from + 1500, from + 1800, from + 4000];
        let m = [round(5000), round(20000)];
        assert_eq!(pieces(&m, true).unwrap().len(), 6);
        // one for every round, not for every part
        assert_eq!((chain(&m, &Turns::Auto, &c).len(), chain(&m[..1], &Turns::Auto, &c).len()), (2, 1));
        assert_eq!(looks_of(&m, &Turns::Auto, &c).len(), 2);
        let on = [(0, 1), (0, 4), (1, 2)];
        let got: Vec<timing::At> = chain(&m, &Turns::Kills(on.to_vec()), &c).into_iter().map(|k| k.0).collect();
        assert_eq!(got, on);
        let whole = Cfg { cut_gaps: false, ..c };
        let got: Vec<timing::At> = chain(&m, &Turns::Kills(on.to_vec()), &whole).into_iter().map(|k| k.0).collect();
        assert_eq!(got, on);
    }

    #[test]
    fn a_part_ends_before_the_scoreboard() {
        let p = Piece { moment: 0, first: 0, kills: vec![69019], from: 68699, to: 69243 };
        assert_eq!(last_tick(&p, None, None), 69243);
        assert_eq!(last_tick(&p, None, Some(69212)), 69208);
        assert_eq!(last_tick(&p, Some(69100), Some(69212)), 69096);
        // it was there before the kill: the kill matters more
        assert_eq!(last_tick(&p, None, Some(69010)), 69243);
        // dead before it starts, the kill is that of a bot the player took over: nothing of it is left
        assert!(last_tick(&p, Some(p.from), None) < p.from);
    }

    #[test]
    fn parts_share_the_disk_and_the_progress() {
        assert_eq!(batches(&[0, 2, 1], &[10.0, 10.0, 25.0], 40.0), [vec![0, 2], vec![1]]);
        assert_eq!(batches(&[0, 1], &[90.0, 1.0], 40.0), [vec![0], vec![1]]);
        assert_eq!(batches(&[0, 1], &[9.0, 1.0], f64::MAX), [vec![0, 1]]);
        assert!(batches(&[], &[], 1.0).is_empty());
        let steps = [(Work::Cs2(1), 30.0), (Work::Picture(1), 50.0), (Work::Join(0), 20.0)];
        assert_eq!((share(&steps, Work::Cs2(1)).0, share(&steps, Work::Join(0)).1), (4.0, 99.0));
        assert_eq!(share(&steps, Work::Cs2(1)).1, share(&steps, Work::Picture(1)).0);
    }

    /// Only the last step, from recordings that are already there: CSGO_DIR=<folder with cs2, csgo, data>
    /// CSGO_FRAMES=847 CSGO_KILLS=<frame,frame> (at 60 fps) CSGO_FPS CSGO_SIZE CSGO_MODE CSGO_BLUR CSGO_OUT=<mp4>, and what `wished` and `track` take.
    /// The recordings have to have the layers where the plan puts the switches
    fn var(k: &str) -> String {
        std::env::var(k).unwrap_or_default()
    }

    fn word<T: serde::de::DeserializeOwned>(k: &str) -> Option<T> {
        serde_json::from_value(var(k).into()).ok()
    }

    /// CSGO_PLAY=one|every|split CSGO_FREEZE=1 CSGO_STYLE=scan,cubes CSGO_COUNT=<switches> CSGO_KILL=<number from 0, or moment:number,...>
    fn wished() -> timing::Wish {
        let at = |k: &str| {
            let (m, k) = k.split_once(':').unwrap_or(("0", k));
            Some((m.parse().ok()?, k.parse().ok()?))
        };
        let kills: Vec<timing::At> = var("CSGO_KILL").split(',').filter_map(at).collect();
        let turns = if kills.is_empty() { var("CSGO_COUNT").parse().map_or(Turns::Auto, Turns::Count) } else { Turns::Kills(kills) };
        let styles = var("CSGO_STYLE").split(',').map(|s| serde_json::from_value(s.into()).ok()).collect();
        timing::Wish { play: word("CSGO_PLAY").unwrap_or_default(), freeze: var("CSGO_FREEZE") == "1", styles, turns, seed: 0 }
    }

    /// CSGO_MUSIC=<sound file>
    fn track(ff: &std::path::Path) -> Option<Track> {
        let f = var("CSGO_MUSIC");
        (!f.is_empty()).then(|| crate::music::load::from_file(ff, f.into()).unwrap_or_else(|e| panic!("{}", e.text())))
    }

    #[test]
    fn old_settings_still_load() {
        let c: Cfg = serde_json::from_str(r#"{"csgo":"D:/x","work":"","mode":"toCs2","size":[960,720],"hq":false,"blur":1.5}"#).unwrap();
        assert_eq!((c.mode, c.play, c.freeze, c.styles.len(), c.music.is_none(), c.music_vol), (Mode::ToCs2, Play::One, false, 0, true, 0.7));
        let c = Cfg { play: Play::Every, styles: vec![None, Some(Style::Gyro)], ..c };
        let c: Cfg = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!((c.play, c.styles), (Play::Every, vec![None, Some(Style::Gyro)]));
        // one style for all, and one that is gone: the other settings stay
        let read = |style: &str| serde_json::from_str::<Cfg>(&format!(r#"{{"style":{style},"fps":120}}"#)).map(|c| (c.styles, c.fps)).unwrap();
        assert_eq!(read("\"cubes\""), (vec![Some(Style::Cubes)], 120));
        assert_eq!(read("\"glass\""), (vec![None], 120));
        assert_eq!(read("null"), (vec![], 120));
    }

    /// Several moments of the same recording behind each other with CSGO_MOMENTS=3
    #[test]
    #[ignore]
    fn join_only() {
        let v = var;
        let two = |k: &str, c| v(k).split_once(c).and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)));
        let hlae = crate::settings::load().paths.hlae;
        let (width, height) = two("CSGO_SIZE", 'x').map_or((960, 720), |(w, h)| (w as u32, h as u32));
        let ffmpeg = crate::ffmpeg::find(&hlae).unwrap();
        let mode = word("CSGO_MODE").unwrap_or_default();
        let one = Moment { kills: v("CSGO_KILLS").split(',').filter_map(|t| t.parse().ok()).collect(), frames: v("CSGO_FRAMES").parse().unwrap() };
        let moments = vec![one; v("CSGO_MOMENTS").parse().unwrap_or(1)];
        let mut cuts = if mode == Mode::Csgo { vec![Cut::default(); moments.len()] } else { timing::plan(&moments, &wished()).unwrap() };
        let (all, mut cut) = timing::whole(&moments, &cuts);
        let song = track(&ffmpeg).map(|t| beat::song(&t, &ffmpeg, &CANCEL).unwrap());
        let beats = song.as_ref().map(|s| beat::fit(&s.rhythm, &all.kills, all.frames, &mut cut));
        timing::lengths(&cut, &mut cuts);
        println!("{:?}\n{cuts:?}\n{beats:?}", timing::chain(&moments, &cuts));
        let fps = v("CSGO_FPS").parse().unwrap_or(FPS);
        let times = (fps / FPS) as usize;
        let t = std::time::Instant::now();
        let out = PathBuf::from(v("CSGO_OUT"));
        let work = out.with_extension("parts");
        fs::create_dir_all(&work).unwrap();
        let track = work.join("track.wav");
        let dir = PathBuf::from(v("CSGO_DIR"));
        let music = song.zip(beats).map(|(song, b)| {
            let kills: Vec<f64> = all.kills.iter().map(|k| k * times as f64).collect();
            beat::write(&track, &song, &b, &cut.finer(times), (&kills, &beat::shots(&dir.join("data"), fps as f64), fps), 0.7).unwrap();
            track.as_path()
        });
        let (mut pieces, mut before) = (Vec::new(), 0);
        for (i, (m, c)) in moments.iter().zip(&cuts).enumerate() {
            let cut = c.clone().finer(times);
            let s = Shot {
                demo: String::new(),
                steamid: String::new(),
                map: String::new(),
                from: 0,
                to: 0,
                fps,
                frames: m.frames * times,
                kills: vec![],
                mode: own_mode(mode, before),
                play: wished().play,
                windows: cut.windows(),
                width,
                height,
                hq: false,
                blur: v("CSGO_BLUR").parse().unwrap_or(2.5) * times as f32,
                dir: dir.clone(),
                cs2: PathBuf::new(),
                csgo: PathBuf::new(),
                ffmpeg: ffmpeg.clone(),
                hlae: hlae.clone().into(),
            };
            before += c.switches.len();
            let game = if music.is_some() { GAME } else { 1.0 };
            if moments.len() == 1 {
                join(&s, cut, music, game, &hlae, &out, &|_, _| ()).unwrap();
            } else {
                pieces.push(work.join(format!("{i}.mov")));
                join(&s, cut, None, game, &hlae, &pieces[i], &|_, _| ()).unwrap();
            }
        }
        if !pieces.is_empty() { glue(&ffmpeg, &work, &pieces, music, &out).unwrap(); }
        println!("joined in {:.1} s", t.elapsed().as_secs_f32());
    }

    fn shot(mode: Mode, windows: &[(usize, usize)]) -> Shot {
        let p = PathBuf::new;
        Shot { demo: String::new(), steamid: String::new(), map: String::new(), from: 0, to: 0, fps: FPS, frames: 100, kills: vec![], mode, play: Play::One, windows: windows.to_vec(), width: 960, height: 720, hq: false, blur: 0.0, dir: p(), cs2: p(), csgo: p(), hlae: p(), ffmpeg: p() }
    }

    /// Moments of several demos: the games start as few times as possible, and the files don't get mixed up
    #[test]
    fn demos_are_recorded_one_after_another() {
        let of = |demo: &str, map: &str, mode| Shot { demo: demo.into(), map: map.into(), ..shot(mode, &[]) };
        let (to, only) = (Mode::ToCsgo, Mode::Csgo);
        let shots = [of("a", "dust2", to), of("b", "mirage", to), of("c", "dust2", to), of("a", "dust2", to), of("b", "mirage", only), of("b", "mirage", to)];
        assert_eq!(order(&shots), [0, 3, 2, 1, 5, 4]);
        assert_eq!(order(&[of("b", "x", only), of("a", "x", to)]), [1, 0]);
        let tag = |demo: &str, id: &str| Source { demo: demo.into(), steamid: id.into(), ..Default::default() }.tag();
        assert_eq!(tag("C:/A.dem", "1"), tag("C:/a.dem", "1"));
        assert!(tag("C:/a.dem", "1") != tag("C:/b.dem", "1") && tag("C:/a.dem", "1") != tag("C:/a.dem", "2"));
    }

    #[test]
    fn games_take_turns_over_the_moments() {
        assert_eq!((own_mode(Mode::ToCsgo, 1), own_mode(Mode::ToCsgo, 2), own_mode(Mode::ToCs2, 1), own_mode(Mode::Csgo, 1)), (Mode::ToCs2, Mode::ToCsgo, Mode::ToCsgo, Mode::Csgo));
        // a moment without a switch needs one game
        let s = shot(Mode::ToCsgo, &[]);
        assert!(s.has(false) && !s.has(true) && s.seen(false, 50) && !s.seen(true, 50));
        let s = shot(Mode::ToCsgo, &[(10, 20), (50, 60)]);
        assert!(s.has(true) && s.seen(false, 5) && s.seen(true, 30) && !s.seen(false, 30) && s.seen(false, 80));
    }

    /// The whole render in both games, the same call as the button on the CS:GO tab. Takes minutes:
    /// CSGO_DEMO=<dem> CSGO_PLAYER=<steamid> CSGO_KILLS=<tick,tick/tick of the next moment> CSGO_MAP=<map> CSGO_OUT=<folder>
    /// (the first two and the map may be lists with | between them, one for every moment)
    /// (CSGO_WHOLE=1: with the dead time, CSGO_HQ=1, CSGO_FPS=120, CSGO_BLUR=2.5, CSGO_MODE=toCs2|csgo, CSGO_SIZE=1920x1080, CSGO_SKINS=<json of skincat::Choice>, CSGO_HAND=demo, and what
    /// `wished` and `track` take; CSGO_SAVED=1: all but the moment as it is chosen in the app,
    /// CSGO_RESUME=1: with the CS2 frames that KEEP=1 or a failed run left) cargo test -p clipforge-core whole_clip -- --ignored --nocapture
    #[test]
    #[ignore]
    fn whole_clip() {
        struct Print;
        impl log::Log for Print {
            fn enabled(&self, m: &log::Metadata) -> bool { m.level() <= log::Level::Info && m.target().contains("csgo") }
            fn log(&self, r: &log::Record) { if self.enabled(r.metadata()) { println!("{}: {}", r.level(), r.args()); } }
            fn flush(&self) {}
        }
        let _ = log::set_logger(&Print).map(|_| log::set_max_level(log::LevelFilter::Info));
        let v = var;
        let paths = crate::settings::load().paths;
        let w = wished();
        let nth = |k: &str, i: usize| v(k).split('|').take(i + 1).last().unwrap_or_default().to_string();
        let pick = |(i, m): (usize, &str)| Pick {
            source: Source { demo: nth("CSGO_DEMO", i), steamid: nth("CSGO_PLAYER", i), map: nth("CSGO_MAP", i), skins: serde_json::from_str(&v("CSGO_SKINS")).unwrap_or_default() },
            kills: m.split(',').filter_map(|t| t.parse().ok()).collect(),
        };
        let job = Job {
            moments: v("CSGO_KILLS").split('/').enumerate().map(pick).collect(),
            cut_gaps: v("CSGO_WHOLE") != "1",
            turns: w.turns,
            mode: word("CSGO_MODE").unwrap_or_default(),
            play: w.play,
            freeze: w.freeze,
            styles: w.styles,
            music: track(&crate::ffmpeg::find(&paths.hlae).unwrap()),
            music_vol: 0.7,
            size: v("CSGO_SIZE").split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).unwrap_or((960, 720)),
            fps: v("CSGO_FPS").parse().unwrap_or(FPS),
            hq: v("CSGO_HQ") == "1",
            blur: v("CSGO_BLUR").parse().unwrap_or(2.5),
            right_hand: v("CSGO_HAND") != "demo",
            cs2: paths.cs2,
            csgo: String::new(),
            hlae: paths.hlae,
            out: v("CSGO_OUT"),
        };
        let job = if v("CSGO_SAVED") == "1" {
            let c = load_cfg();
            let mut moments = job.moments;
            for s in moments.iter_mut().map(|m| &mut m.source) { s.skins = crate::skincat::choice(&s.demo, &s.steamid); }
            Job {
                moments,
                mode: c.mode, play: c.play, freeze: c.freeze, styles: c.styles, music: c.music, music_vol: c.music_vol, size: c.size, fps: c.fps, hq: c.hq, cut_gaps: c.cut_gaps,
                blur: c.blur, right_hand: c.right_hand, csgo: c.csgo, out: paths.out,
                ..job
            }
        } else { job };
        let t = std::time::Instant::now();
        let last = std::sync::Mutex::new("");
        let res = render(job, &|e| match e {
            Ev::Progress(s, ..) => {
                let mut l = last.lock().unwrap();
                if *l != s {
                    println!("{:6.1} s  {s}", t.elapsed().as_secs_f32());
                    *l = s;
                }
            }
            Ev::Moment(i, n) => println!("{:6.1} s  moment {} of {n}", t.elapsed().as_secs_f32(), i + 1),
            Ev::Share(from, to) => println!("{:6.1} s  {from:.0}..{to:.0}%", t.elapsed().as_secs_f32()),
            Ev::Warning(w) => println!("{:6.1} s  warning: {w}", t.elapsed().as_secs_f32()),
            Ev::Note(n) => println!("{:6.1} s  note: {n:?}", t.elapsed().as_secs_f32()),
        });
        println!("{:6.1} s  {res:?}", t.elapsed().as_secs_f32());
        assert!(std::path::Path::new(&res.unwrap()).exists());
    }
}
