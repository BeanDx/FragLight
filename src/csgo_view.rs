// CS:GO tab: a demo moment that starts in CS2 and turns into CS:GO on the way. The backend is core::csgo
// (setup of the game folder, recording in both games, the transition). Demo, player and moments are shared
// with the Demo tab; progress comes from a background thread into a queue that the window drains on a timer.
use crate::bodycam_view::{bar, empty, fmt_dur, hoverable};
use crate::{ACC, DIM, HEAD, LINE_HI, MONO, MONO_B, RED, TEAL, TEXT, UI_M, WARN};
use crate::{App, H, Msg, blocking, ca, col, home, mix, white};
use clipforge_core::csgo::timing::{At, Turns};
use clipforge_core::csgo::{self, Cfg, Ev, Job, Mode, Play, Style, install};
use clipforge_core::demo::Clip;
use clipforge_core::rec::overlay::OverlayState;
use iced::gradient::Linear;
use iced::widget::{Space, column, container, image, row, slider, space, stack, text};
use iced::{Background, Border, Color, Element, Gradient, Length, Padding, Radians, Task};
use std::f32::consts::PI;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const STEAM_INSTALL: &str = "steam://install/4465480";
// measured on an RX 9070 GRE with a 14 s clip: both games start, load the map and record, then the frames are joined
/// About how many seconds a clip of this length takes; one switch is measured with 14.6 s at 960x720
fn seconds(c: &Cfg, length: f64) -> f64 {
    let base = match (c.mode, c.play) {
        (Mode::Csgo, _) => 120.0,
        // not measured as a whole: CS:GO only, as much for CS2, and 25 s for the transitions, more when all is drawn twice
        (_, Play::Every) => 265.0,
        (_, Play::Split) => 290.0,
        (Mode::ToCsgo, Play::One) => 170.0,
        (Mode::ToCs2, Play::One) => 225.0,
    };
    let size = (c.size.0 * c.size.1) as f64 / (960.0 * 720.0);
    // the games start and load for about a third of it
    base * (0.3 + 0.7 * length / 14.6 * c.fps as f64 / csgo::FPS as f64) * (0.6 + 0.4 * size)
}

const HV_FOLDER: u32 = 1;
const HV_AUTO: u32 = 2;
const HV_STEAM: u32 = 3;
const HV_CHECK: u32 = 4;
const HV_INSTALL: u32 = 5;
const HV_REMOVE: u32 = 6;
const HV_DEMO: u32 = 7;
const HV_GO: u32 = 8;
const HV_STOP: u32 = 9;
const HV_SHOW: u32 = 10;
const HV_GALLERY: u32 = 11;
const HV_FILE: u32 = 12;
const HV_Q: u32 = 20; // +0/+1
const HV_MODE: u32 = 24; // +i
const HV_FORM: u32 = 28; // +0/+1
const HV_BLUR: u32 = 30; // +i
const HV_SIZE: u32 = 34; // +i
const HV_PLAY: u32 = 70; // +i
const HV_FPS: u32 = 78; // +0/+1
const HV_FREEZE: u32 = 74; // +0/+1
const HV_HAND: u32 = 76; // +0/+1
const HV_STYLE: u32 = 80; // +0 different ones, +1 + i
const HV_SAME: u32 = 90;
const HV_MIX: u32 = 91;
const HV_COUNT: u32 = 40; // +0 auto, +n
const HV_PLAYER: u32 = 200; // +i
const HV_MO: u32 = 1000; // + round, 3D preview + 1000
const HV_PART: u32 = 4000; // + 32 * round + i
const HV_KILL: u32 = 10000; // + 64 * round + kill
const HV_WHICH: u32 = 20000; // + number of the switch

/// Most switches that are offered as a number
const MOST: usize = 6;

/// Motion blur presets: exposure in 60ths of a second
const BLUR: [(f32, &str); 4] = [(0.0, "No blur"), (1.0, "Normal"), (2.5, "Very strong"), (4.0, "Insane")];

/// Names of the transitions and what one sees, in the order of the list (assets/styles.mjpg has the same)
pub(crate) const STYLES: [(Style, &str, &str); 5] = [
    (Style::Build, "Assembly", "Arrows take the map apart and put the other one together"),
    (Style::Scan, "Scan", "A wave of light runs through the map and redraws it"),
    (Style::Tiles, "Tiles", "Walls and floors turn over piece by piece"),
    (Style::Gyro, "Gyroscope", "Rings of the picture turn over one after another"),
    (Style::Cubes, "Cubes", "The map flies apart in cubes, the other one lands"),
];

#[derive(Debug, Clone)]
enum CEv {
    Prog(&'static str, u64, u64),
    /// moment that is recorded now, and all
    Moment(usize, usize),
    Warn(String),
    Done(Result<String, String>),
    Inst(&'static str, u64, u64),
    InstDone(Result<(), String>),
}

static QUEUE: Mutex<Vec<CEv>> = Mutex::new(Vec::new());

fn push(e: CEv) {
    if let Ok(mut q) = QUEUE.lock() {
        q.push(e);
    }
}

#[derive(Debug, Clone)]
pub enum CgMsg {
    Status(Box<install::Status>),
    Check,
    Browse,
    Browsed(Option<String>),
    AutoFolder,
    Steam,
    Install,
    Remove,
    Pick(u32),
    /// round, and its kills that go into the clip
    Part(u32, usize, usize),
    /// how many switches; None is automatic
    Count(Option<usize>),
    /// a switch on this kill, or none any more
    Turn(At),
    /// the switch whose transition is being chosen
    Which(usize),
    Mode(Mode),
    Play(Play),
    /// the time stands still on the kill
    Freeze(bool),
    RightHand(bool),
    /// transition of the switch that is being chosen; None: the app picks one
    Style(Option<Style>),
    /// all switches get the transition of this one
    SameStyle,
    /// the app picks different ones for all
    MixStyles,
    Size((u32, u32)),
    Fps(u32),
    High(bool),
    /// show or hide the demo list while a demo is open
    Demos(bool),
    Blur(f32),
    Start,
    Stop,
    Poll,
    Reveal(String),
}

pub struct CgUi {
    pub(crate) cfg: Cfg,
    pub(crate) peek: crate::style_peek::Peek,
    st: Option<install::Status>,
    checking: bool,
    /// setup in progress: stage, done, total
    inst: Option<(&'static str, u64, u64)>,
    inst_err: Option<String>,
    run: Option<(&'static str, u64, u64)>,
    result: Option<String>,
    err: Option<String>,
    warn: Option<String>,
    /// moment that is recorded now, and all
    moment: (usize, usize),
    /// picked rounds for the "demo|player" pair; reset when that changes
    pick: Option<(String, Vec<u32>)>,
    /// kills of a round that go into the clip; without an entry: the part with the most kills
    parts: HashMap<u32, (usize, usize)>,
    /// where the games change
    turns: Turns,
    /// number of the switch whose transition is being chosen
    which: usize,
    /// the demo list is shown for this open demo
    demos: Option<String>,
    /// CLIPFORGE_CSGO="<steamid> <round,round>": makes that clip as soon as the demo is open (for testing)
    auto: Option<String>,
}

impl Default for CgUi {
    fn default() -> Self {
        CgUi { cfg: csgo::load_cfg(), peek: Default::default(), st: None, checking: false, inst: None, inst_err: None, run: None, result: None, err: None, warn: None, moment: (0, 1), pick: None, parts: HashMap::new(), turns: Turns::Auto, which: 0, demos: None, auto: std::env::var("CLIPFORGE_CSGO").ok() }
    }
}

fn stage_name(s: &str) -> &'static str {
    match s {
        "music" => t!("Getting the track"),
        "export" => t!("Reading the moment from the demo"),
        "cs2" => t!("Recording in CS2"),
        "csgo" => t!("Recording in CS:GO"),
        "join" => t!("Building the transition"),
        "glue" => t!("Putting the moments together"),
        "metamod" => t!("Downloading Metamod"),
        "sourcemod" => t!("Downloading SourceMod"),
        "plugin" => t!("Adding the replay plugin"),
        "done" => t!("Done"),
        _ => "",
    }
}

/// The tests press the buttons too, the settings of the player are not theirs to change
pub(crate) fn save_cfg(c: &csgo::Cfg) {
    if !cfg!(test) {
        csgo::save_cfg(c);
    }
}

/// How far the whole render is, 0..100. `moment`: the one that is recorded now, and all
fn percent((step, done, of): (&str, u64, u64), (now, all): (usize, usize), mode: Mode) -> f32 {
    let part = if of > 0 { (done as f32 / of as f32).min(1.0) } else { 0.0 };
    // every moment takes its share of the way
    let share = |part: f32| if all > 1 { 4.0 + 95.0 * (now as f32 + (part - 4.0) / 96.0) / all as f32 } else { part };
    match step {
        "music" => 1.0,
        "export" => 2.0,
        "cs2" => share(4.0 + 38.0 * part),
        "csgo" if mode == Mode::Csgo => share(4.0 + 84.0 * part),
        "csgo" => share(42.0 + 46.0 * part),
        "join" => share(88.0 + 12.0 * part),
        "glue" => 99.0,
        _ => 100.0,
    }
}

/// What is going on, with the number of the moment when there are several
fn state_name(step: &str, (now, all): (usize, usize)) -> String {
    match step {
        "cs2" | "csgo" | "join" if all > 1 => format!("{} · {}", t!("moment {i} of {n}", i = now + 1, n = all), stage_name(step)),
        _ => stage_name(step).to_string(),
    }
}

/// The progress for the hint over the game
fn hint(run: (&str, u64, u64), moment: (usize, usize), mode: Mode) -> OverlayState {
    OverlayState { phase: "rec", key: String::new(), title: state_name(run.0, moment), clip: moment.0 + 1, total: moment.1, pct: percent(run, moment, mode) }
}

fn map_info(map: &str) -> Option<bool> {
    csgo::MAPS.iter().find(|m| m.0 == map).map(|m| m.2)
}

impl App {
    pub(crate) fn cg_enter(&mut self) -> Task<Msg> {
        let dir = self.cg.cfg.csgo.clone();
        let running = self.cg.run.is_some();
        let check = move || {
            if !running { install::update(&dir); }
            install::status(&dir)
        };
        Task::perform(blocking(check), |s| Msg::Cg(CgMsg::Status(Box::new(s))))
    }

    pub(crate) fn cg_sub(&self) -> Option<iced::Subscription<Msg>> {
        (self.cg.run.is_some() || self.cg.inst.is_some() || self.cg.auto.is_some()).then(|| iced::time::every(Duration::from_millis(250)).map(|_| Msg::Cg(CgMsg::Poll)))
    }

    fn cg_key(&self) -> String {
        format!("{}|{}", self.demo.parsed.as_ref().map_or("", |p| p.path.as_str()), self.demo_player().unwrap_or_default())
    }

    /// The picked rounds in their order
    fn cg_sel(&self) -> Vec<&Clip> {
        let key = self.cg_key();
        let Some((_, rounds)) = self.cg.pick.as_ref().filter(|(k, _)| *k == key) else { return Vec::new() };
        self.bc_clips().into_iter().filter(|c| rounds.contains(&c.round)).collect()
    }

    /// Whose skins the list shows: demo, player and the ticks of the picked moments
    pub(crate) fn cg_skins(&self) -> Option<(String, String, Vec<(u32, u32)>)> {
        let (sel, p) = (self.cg_sel(), self.demo.parsed.as_ref()?);
        map_info(&self.bc_map())?;
        let ranges: Vec<(u32, u32)> = sel.iter().map(|c| (c.start.max(0) as u32, c.end.max(0) as u32)).collect();
        (!ranges.is_empty()).then_some((p.path.clone(), self.demo_player()?, ranges))
    }

    /// Kill ticks of a moment in their order
    fn cg_ticks(c: &Clip) -> Vec<i64> {
        let mut t = if c.raw_ticks.is_empty() { c.kill_ticks.clone() } else { c.raw_ticks.clone() };
        t.sort_unstable();
        t
    }

    /// Kill ticks of every moment of the clip, and where the games change
    pub(crate) fn cg_picked(&self) -> Option<(Vec<Vec<i64>>, Turns)> {
        let ticks = |c: &&Clip| {
            let t = Self::cg_ticks(c);
            let (a, b) = self.cg_part(c.round, &t);
            t[a..b].to_vec()
        };
        let moments: Vec<Vec<i64>> = self.cg_sel().iter().map(ticks).collect();
        (!moments.is_empty() && moments.iter().all(|m| !m.is_empty())).then(|| (moments, self.cg.turns.clone()))
    }

    /// The kills on which the clip changes the game, as the render plans it
    fn cg_chain(&self, turns: &Turns) -> Vec<(At, bool)> {
        self.cg_picked().map_or(Vec::new(), |(m, _)| csgo::chain(&m, turns, &self.cg.cfg))
    }

    /// The transitions of all switches as the render will make them
    fn cg_looks(&self) -> Vec<Style> {
        self.cg_picked().map_or(Vec::new(), |(m, t)| csgo::looks_of(&m, &t, &self.cg.cfg))
    }

    /// Number of the switch whose transition is being chosen
    fn cg_which(&self) -> usize {
        self.cg.which.min(self.cg_chain(&self.cg.turns).len().saturating_sub(1))
    }

    /// Kills of the round that go into the clip
    fn cg_part(&self, round: u32, ticks: &[i64]) -> (usize, usize) {
        if let Some(p) = self.cg.parts.get(&round).filter(|p| p.0 < p.1 && p.1 <= ticks.len()) {
            return *p;
        }
        // the first one of the longest parts
        csgo::parts(ticks).into_iter().rev().max_by_key(|r| r.len()).map_or((0, 0), |r| (r.start, r.end))
    }

    pub(crate) fn cg_update(&mut self, m: CgMsg) -> Task<Msg> {
        self.now = Instant::now();
        if matches!(m, CgMsg::Pick(_) | CgMsg::Part(..) | CgMsg::Count(_) | CgMsg::Turn(_) | CgMsg::Mode(_) | CgMsg::Play(_) | CgMsg::Freeze(_) | CgMsg::Style(_) | CgMsg::SameStyle | CgMsg::MixStyles) {
            self.music_stale();
        }
        // a switch keeps its transition when others come or go
        let kept = matches!(m, CgMsg::Count(_) | CgMsg::Turn(_)).then(|| self.cg_chain(&self.cg.turns));
        match m {
            CgMsg::Status(s) => {
                self.cg.checking = false;
                self.cg.st = Some(*s);
            }
            CgMsg::Check => {
                self.cg.checking = true;
                return self.cg_enter();
            }
            CgMsg::Browse => {
                return Task::perform(
                    blocking(|| rfd::FileDialog::new().set_title(t!("Folder with csgo.exe")).pick_folder().map(|p| p.to_string_lossy().into_owned())),
                    |p| Msg::Cg(CgMsg::Browsed(p)),
                );
            }
            CgMsg::Browsed(p) => {
                if let Some(p) = p {
                    self.cg.cfg.csgo = p;
                    save_cfg(&self.cg.cfg);
                    return self.cg_enter();
                }
            }
            CgMsg::AutoFolder => {
                self.cg.cfg.csgo.clear();
                save_cfg(&self.cg.cfg);
                return self.cg_enter();
            }
            CgMsg::Steam => clipforge_core::util::open_url(STEAM_INSTALL),
            CgMsg::Install | CgMsg::Remove if self.cg.inst.is_some() || self.cg.run.is_some() => {}
            CgMsg::Install => {
                let dir = self.cg.cfg.csgo.clone();
                self.cg.inst_err = None;
                self.cg.inst = Some(("metamod", 0, 0));
                std::thread::spawn(move || {
                    let res = install::run(&dir, &|s, d, t| push(CEv::Inst(s, d, t)));
                    push(CEv::InstDone(res));
                });
            }
            CgMsg::Remove => {
                let dir = self.cg.cfg.csgo.clone();
                self.cg.inst_err = None;
                self.cg.inst = Some(("", 0, 0));
                std::thread::spawn(move || push(CEv::InstDone(install::remove(&dir))));
            }
            CgMsg::Pick(r) => {
                let key = self.cg_key();
                let mut rounds = self.cg.pick.take().filter(|p| p.0 == key).map(|p| p.1).unwrap_or_default();
                match rounds.iter().position(|x| *x == r) {
                    Some(i) => drop(rounds.remove(i)),
                    None => rounds.push(r),
                }
                self.cg.pick = Some((key, rounds));
                self.cg.parts.remove(&r);
                self.cg.turns = Turns::Auto;
            }
            CgMsg::Part(r, a, b) => {
                self.cg.parts.insert(r, (a, b));
                self.cg.turns = Turns::Auto;
            }
            CgMsg::Count(n) => self.cg.turns = n.map_or(Turns::Auto, Turns::Count),
            CgMsg::Turn(at) => {
                let mut kills = match &self.cg.turns {
                    Turns::Kills(v) => v.clone(),
                    _ => self.cg_chain(&self.cg.turns).into_iter().map(|k| k.0).collect(),
                };
                match kills.iter().position(|k| *k == at) {
                    Some(i) => drop(kills.remove(i)),
                    None => kills.push(at),
                }
                kills.sort_unstable();
                self.cg.turns = if kills.is_empty() { Turns::Auto } else { Turns::Kills(kills) };
            }
            CgMsg::Which(i) => self.cg.which = i,
            CgMsg::SameStyle => {
                let n = self.cg_chain(&self.cg.turns).len();
                if let Some(s) = self.cg_looks().get(self.cg_which()) {
                    self.cg.cfg.styles = vec![Some(*s); n];
                    save_cfg(&self.cg.cfg);
                }
            }
            CgMsg::MixStyles => {
                self.cg.cfg.styles.clear();
                save_cfg(&self.cg.cfg);
            }
            CgMsg::Mode(m) => {
                self.cg.cfg.mode = m;
                save_cfg(&self.cg.cfg);
            }
            CgMsg::Play(p) => {
                self.cg.cfg.play = p;
                save_cfg(&self.cg.cfg);
            }
            CgMsg::Freeze(on) => {
                self.cg.cfg.freeze = on;
                save_cfg(&self.cg.cfg);
            }
            CgMsg::RightHand(on) => {
                self.cg.cfg.right_hand = on;
                save_cfg(&self.cg.cfg);
            }
            CgMsg::Style(s) => {
                let i = self.cg_which();
                let list = &mut self.cg.cfg.styles;
                list.resize(list.len().max(i + 1), None);
                list[i] = s;
                save_cfg(&self.cg.cfg);
            }
            CgMsg::Size(s) => {
                self.cg.cfg.size = s;
                save_cfg(&self.cg.cfg);
            }
            CgMsg::Fps(v) => {
                self.cg.cfg.fps = v;
                save_cfg(&self.cg.cfg);
            }
            CgMsg::Demos(on) => self.cg.demos = self.demo.parsed.as_ref().filter(|_| on).map(|p| p.path.clone()),
            CgMsg::High(on) => {
                self.cg.cfg.hq = on;
                save_cfg(&self.cg.cfg);
            }
            CgMsg::Blur(v) => {
                self.cg.cfg.blur = v;
                save_cfg(&self.cg.cfg);
            }
            CgMsg::Start => self.cg_start(),
            CgMsg::Stop => csgo::cancel(),
            CgMsg::Reveal(p) => crate::render_view::reveal(&p),
            CgMsg::Poll => return self.cg_poll(),
        }
        if let Some(old) = kept {
            let styles = std::mem::take(&mut self.cg.cfg.styles);
            let find = |at: &At| old.iter().position(|o| o.0 == *at).and_then(|i| styles.get(i).copied().flatten());
            self.cg.cfg.styles = self.cg_chain(&self.cg.turns).iter().map(|k| find(&k.0)).collect();
            save_cfg(&self.cg.cfg);
        }
        Task::none()
    }

    fn cg_poll(&mut self) -> Task<Msg> {
        let evs: Vec<CEv> = QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        let mut refresh = false;
        let c = &mut self.cg;
        for e in evs {
            match e {
                CEv::Prog(s, d, t) => c.run = Some((s, d, t)),
                CEv::Moment(i, n) => c.moment = (i, n),
                CEv::Warn(w) => c.warn = Some(w),
                CEv::Done(res) => {
                    log::info!("CS:GO clip: {res:?}");
                    c.run = None;
                    match res {
                        Ok(f) => c.result = Some(f),
                        Err(e) => c.err = Some(e),
                    }
                }
                CEv::Inst(s, d, t) => c.inst = Some((s, d, t)),
                CEv::InstDone(res) => {
                    c.inst = None;
                    c.inst_err = res.err();
                    refresh = true;
                }
            }
        }
        if self.cg.auto.is_some() && self.cg.st.as_ref().is_some_and(|s| s.ready()) && !self.bc_map().is_empty() {
            let want = self.cg.auto.take().unwrap_or_default();
            if let Some((id, rounds)) = want.split_once(' ') {
                self.demo.player = Some(id.into());
                self.cg.pick = Some((self.cg_key(), rounds.split(',').filter_map(|r| r.parse().ok()).collect()));
                self.cg_start();
            }
        }
        if refresh { self.cg_enter() } else { Task::none() }
    }

    fn cg_start(&mut self) {
        let (Some((moments, turns)), Some(p), Some(id)) = (self.cg_picked(), self.demo.parsed.as_ref(), self.demo_player()) else { return };
        if self.cg.run.is_some() {
            return;
        }
        let cfg = &self.cg.cfg;
        let paths = &self.settings.paths;
        let job = Job {
            demo: p.path.clone(),
            steamid: id.clone(),
            map: self.bc_map(),
            moments,
            turns,
            mode: cfg.mode,
            play: cfg.play,
            freeze: cfg.freeze,
            styles: cfg.styles.clone(),
            music: cfg.music.clone(),
            music_vol: cfg.music_vol,
            size: cfg.size,
            fps: cfg.fps,
            hq: cfg.hq,
            blur: cfg.blur,
            skins: clipforge_core::skincat::choice(&p.path, &id),
            right_hand: cfg.right_hand,
            cs2: paths.cs2.clone(),
            csgo: cfg.csgo.clone(),
            hlae: paths.hlae.clone(),
            out: paths.out.clone(),
        };
        self.mus.leave();
        let c = &mut self.cg;
        c.err = None;
        c.warn = None;
        c.result = None;
        c.moment = (0, 1);
        c.run = Some(("export", 0, 0));
        if let Ok(mut q) = QUEUE.lock() {
            q.clear();
        }
        std::thread::spawn(move || {
            let mode = job.mode;
            let state = Mutex::new((("export", 0, 0), (0, 1)));
            let over = AtomicBool::new(false);
            let res = std::thread::scope(|s| {
                // the hint over the picture of the game gets the progress from here, without waiting for the window
                s.spawn(|| {
                    while !over.load(Ordering::SeqCst) {
                        let (run, moment) = *state.lock().unwrap();
                        let hint = csgo::on_screen().map(|r| (hint(run, moment, mode), r));
                        crate::overlay::feed(&hint);
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    crate::overlay::kill();
                });
                let res = csgo::render(job, &|e| match e {
                    Ev::Progress(s, d, t) => {
                        state.lock().unwrap().0 = (s, d, t);
                        push(CEv::Prog(s, d, t));
                    }
                    Ev::Moment(i, n) => {
                        state.lock().unwrap().1 = (i, n);
                        push(CEv::Moment(i, n));
                    }
                    Ev::Warning(w) => push(CEv::Warn(w)),
                });
                over.store(true, Ordering::SeqCst);
                res
            });
            push(CEv::Done(res));
        });
    }

    // ---------- view ----------

    pub(crate) fn csgo_page(&self) -> Element<'_, Msg> {
        let mut page = column![self.rise(self.cg_hero(), self.enter(0.0))].spacing(18).max_width(1260);
        if self.cg.st.is_some() {
            page = page.push(self.rise(self.cg_setup(), self.enter(0.04)));
        }
        page = page.push(self.rise(self.cg_moment_card(), self.enter(0.07)));
        if self.cg_skins().is_some() {
            page = page.push(self.rise(self.skins_csgo(), self.enter(0.085)));
        }
        page = page.extend([
            self.rise(self.cg_settings(), self.enter(0.1)),
        ]);
        // the split screen has no transitions
        if self.cg.cfg.mode != Mode::Csgo && self.cg.cfg.play != Play::Split {
            page = page.push(self.rise(self.cg_transitions(), self.enter(0.107)));
        }
        page = page.extend([
            self.rise(self.music_card(), self.enter(0.115)),
            self.rise(self.cg_launch(), self.enter(0.13)),
        ]);
        container(page).padding(Padding { top: 48.0, bottom: 40.0, left: 40.0, right: 40.0 }).center_x(Length::Fill).into()
    }

    fn cg_btn<'a>(&self, id: u32, label: &'a str, m: CgMsg) -> Element<'a, Msg> {
        self.chip_btn(H::Cg(id), label, Msg::Cg(m))
    }

    fn cg_hero(&self) -> Element<'_, Msg> {
        static POSTER: std::sync::OnceLock<image::Handle> = std::sync::OnceLock::new();
        let poster = POSTER.get_or_init(|| image::Handle::from_bytes(&include_bytes!("../assets/csgo.jpg")[..]));
        let pic = image(poster.clone()).width(Length::Fill).height(Length::Fill).content_fit(iced::ContentFit::Cover).border_radius(14.0);
        let shade = container(Space::new()).width(Length::Fill).height(Length::Fill).style(|_| container::Style {
            background: Some(Background::Gradient(Gradient::Linear(
                Linear::new(Radians(PI / 2.0))
                    .add_stop(0.0, Color::from_rgba8(5, 6, 10, 0.95))
                    .add_stop(0.42, Color::from_rgba8(5, 6, 10, 0.8))
                    .add_stop(0.75, Color::from_rgba8(5, 6, 10, 0.12))
                    .add_stop(1.0, Color::from_rgba8(5, 6, 10, 0.0)),
            ))),
            border: Border { radius: 14.0.into(), ..Default::default() },
            ..Default::default()
        });
        let beta = container(text("BETA").font(MONO_B).size(10).color(col(ACC))).padding([2, 7]).style(|_| container::Style {
            border: Border { color: ca(ACC, 0.7), width: 1.0, radius: 6.0.into() },
            ..Default::default()
        });
        let txt = column![
            text("CS2 → CS:GO").font(MONO).size(11.5).color(col(ACC)),
            row![text("CS:GO").font(HEAD).size(32).color(Color::WHITE), beta].spacing(12).align_y(iced::Alignment::Center),
            text(t!("The clip starts in CS2 and turns into CS:GO on the way: walls, floor, HUD and the gun come apart piece by piece, and the old game is built in their place. The second half is recorded in the real CS:GO, with the same view, shots and kills."))
                .size(14)
                .color(col(0xc9d2dc)),
        ]
        .spacing(10)
        .max_width(580);
        let body = container(txt).padding([26, 28]).height(Length::Fill).align_y(iced::Alignment::End);
        container(stack![pic, shade, body].height(270))
            .style(|_| container::Style {
                border: Border { color: col(LINE_HI), width: 1.0, radius: 14.0.into() },
                background: Some(Background::Color(col(0x05070a))),
                ..Default::default()
            })
            .into()
    }

    // ---- setup ----

    fn cg_setup(&self) -> Element<'_, Msg> {
        let c = &self.cg;
        let Some(st) = c.st.as_ref() else { return Space::new().into() };
        let busy = c.inst.is_some();
        let line = |ok: bool, name: &'static str, note: String| -> Element<'_, Msg> {
            row![
                text(if ok { "✓" } else { "○" }).font(MONO_B).size(12).color(if ok { col(TEAL) } else { col(WARN) }).width(16),
                text(name).size(13.5).color(col(TEXT)).width(Length::FillPortion(4)),
                text(note).font(MONO).size(11).color(col(DIM)).width(Length::FillPortion(7)),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center)
            .into()
        };
        let mark = |ok: bool| if ok { t!("ready").to_string() } else { t!("not installed").to_string() };
        let mut body = column![
            line(st.csgo.is_some(), "CS:GO", st.csgo.as_ref().map_or_else(|| t!("not found").to_string(), |p| p.display().to_string())),
            line(st.metamod && st.sourcemod, "Metamod + SourceMod", mark(st.metamod && st.sourcemod)),
            line(st.plugin, t!("Replay plugin"), mark(st.plugin)),
        ]
        .spacing(8);
        let mut btns = row![].spacing(8).align_y(iced::Alignment::Center);
        if st.csgo.is_none() {
            body = body.push(text(t!("CS:GO is a separate free app in Steam, about 32 GB. It shows up in the library of everyone who had the game.")).size(13).color(col(0xc9d2dc)));
            btns = btns.push(self.ghost_btn(H::Cg(HV_STEAM), t!("Install from Steam").into(), Msg::Cg(CgMsg::Steam)));
        } else if !st.ready() && !busy {
            body = body.push(text(t!("A local CS:GO server replays the moment with bots. For that it needs Metamod and SourceMod: they are downloaded from their official site into the CS:GO folder. CS2 isn't changed, and the game starts with -insecure, without VAC servers.")).size(13).color(col(0xc9d2dc)));
            btns = btns.push(self.go_btn(H::Cg(HV_INSTALL), t!("Install").into(), true, Msg::Cg(CgMsg::Install)));
        }
        if let Some((s, d, n)) = c.inst {
            let mb = if n > 0 { format!("{} · {:.1} / {:.1} MB", stage_name(s), d as f64 / 1e6, n as f64 / 1e6) } else { stage_name(s).to_string() };
            body = body.push(text(mb).font(MONO).size(11.5).color(col(ACC))).push(bar(if n > 0 { d as f32 / n as f32 } else { 0.08 }, 4.0));
        }
        if let Some(e) = &c.inst_err {
            body = body.push(text(e.clone()).font(MONO).size(12).color(col(RED)));
        }
        btns = btns.push(space::horizontal());
        if !busy {
            btns = btns.push(self.cg_btn(HV_FOLDER, t!("Choose folder"), CgMsg::Browse));
            if !c.cfg.csgo.is_empty() {
                btns = btns.push(self.cg_btn(HV_AUTO, t!("Find it for me"), CgMsg::AutoFolder));
            }
            if st.plugin && c.run.is_none() {
                btns = btns.push(self.cg_btn(HV_REMOVE, t!("Remove from the game"), CgMsg::Remove));
            }
            btns = btns.push(self.cg_btn(HV_CHECK, if c.checking { t!("checking...") } else { t!("Check again") }, CgMsg::Check));
        }
        let meta = if st.ready() { t!("all set") } else { t!("something is missing") };
        self.card(t!("What it needs"), meta.into(), body.push(btns), Length::Fill)
    }

    // ---- moment ----

    fn cg_moment_card(&self) -> Element<'_, Msg> {
        let d = &self.demo;
        let map = self.bc_map();
        let clips = self.bc_clips();
        let open = d.parsed.is_some() || d.opening.is_some();
        let listed = !open || (d.opening.is_none() && self.cg.demos.is_some() && self.cg.demos.as_deref() == d.parsed.as_ref().map(|p| p.path.as_str()));
        let mut body = column![
            row![
                text("!").font(MONO_B).size(13).color(col(WARN)),
                text(t!("Not every map works perfectly. Dust2, Mirage, Nuke, Ancient, Anubis and Vertigo are close in both games. Inferno, Overpass and Train were rebuilt in CS2, so there players can end up inside walls.")).size(13).color(col(DIM)).width(Length::Fill),
            ]
            .spacing(10)
        ]
        .spacing(12);
        let mut change = None;
        if listed {
            let file = self.chip_btn(H::Cg(HV_FILE), t!("Choose .dem"), Msg::Demo(crate::demo_view::DMsg::Pick));
            let btns: Element<Msg> = if open { row![self.cg_btn(HV_DEMO, t!("Back to the moments"), CgMsg::Demos(false)), file].spacing(8).into() } else { file };
            let (_, list) = self.recent_list(|m| map_info(m).is_some(), btns);
            body = body.push(text(t!("Demos on maps that CS:GO has. A file can also be dropped into the window.")).size(13).color(col(DIM))).push(list);
        } else if d.opening.is_some() || map.is_empty() {
            body = body.push(text(t!("reading the demo...")).font(MONO).size(12).color(col(DIM)));
        } else if map_info(&map).is_none() {
            body = body.push(empty(
                t!("{map} doesn't exist in CS:GO. Open a demo on another map.", map = home::map_name(&map)),
                vec![self.ghost_btn(H::Cg(HV_DEMO), t!("Another demo").into(), Msg::Cg(CgMsg::Demos(true)))],
            ));
        } else {
            change = Some(self.cg_btn(HV_DEMO, t!("Change demo"), CgMsg::Demos(true)));
            if map_info(&map) == Some(false) {
                body = body.push(text(t!("{map} was rebuilt for CS2: walls and passages are in other places, so the clip may look bad.", map = home::map_name(&map))).size(13).color(col(WARN)));
            }
            body = body.push(crate::demo_view::grid(self.player_tiles(|i| H::Cg(HV_PLAYER + i)), 5));
            if clips.is_empty() {
                body = body.push(text(t!("This player has no moments, pick another one.")).size(13.5).color(col(DIM)));
            } else {
                let sel: Vec<u32> = self.cg_sel().iter().map(|c| c.round).collect();
                let cards = clips
                    .iter()
                    .map(|c| {
                        let sub = clipforge_core::i18n::plural(c.kill_ticks.len() as u64, "{n} kill", "{n} kills");
                        self.moment_tile(c, sel.contains(&c.round), H::Cg(HV_MO + c.round), H::Cg(HV_MO + 1000 + c.round), sub, Msg::Cg(CgMsg::Pick(c.round)))
                    })
                    .collect();
                body = body.push(crate::demo_view::grid(cards, 4));
                body = body.push(text(t!("Pick one moment or several: they go into one clip in the order of the match.")).size(12).color(col(DIM)));
            }
            body = body.push(self.cg_parts());
            if self.cg.cfg.mode != Mode::Csgo && self.cg.cfg.play == Play::One && self.cg_picked().is_some() {
                body = body.push(self.cg_turns());
            }
        }
        let meta = if open { if map.is_empty() { "...".into() } else { home::map_name(&map) } } else { t!("no demo open").into() };
        self.card_with(t!("Moment"), meta, change, body, Length::Fill)
    }

    /// Parts of the rounds with long pauses between the kills; None: there is nothing to choose
    fn cg_parts(&self) -> Option<Element<'_, Msg>> {
        let mut body = column![].spacing(8);
        let sel = self.cg_sel();
        let mut any = false;
        for c in &sel {
            let ticks = Self::cg_ticks(c);
            let parts = csgo::parts(&ticks);
            if parts.len() < 2 { continue; }
            any = true;
            let now = self.cg_part(c.round, &ticks);
            let whole = 0..ticks.len();
            let title = if sel.len() > 1 { format!("{} · R{:02}", t!("What to record"), c.round) } else { t!("What to record").to_string() };
            let mut r = row![text(title).size(14).color(col(TEXT)).width(180)].spacing(8).align_y(iced::Alignment::Center);
            for (i, p) in parts.into_iter().chain([whole.clone()]).enumerate() {
                let name = if p == whole {
                    t!("Whole round").to_string()
                } else if p.len() == 1 {
                    t!("Kill {n}", n = p.start + 1)
                } else {
                    t!("Kills {a}-{b}", a = p.start + 1, b = p.end)
                };
                let label = format!("{name} · {}", fmt_dur(csgo::length(&ticks[p.clone()])));
                r = r.push(self.cg_opt(HV_PART + 32 * c.round + i as u32, label, now == (p.start, p.end), CgMsg::Part(c.round, p.start, p.end)));
            }
            body = body.push(r.wrap());
        }
        any.then(|| body.push(text(t!("The kills of this round are far apart, so by default only the best part is recorded.")).size(12).color(col(DIM))).into())
    }

    /// How often and where the games change: a number, and all kills of the clip in their order, each a button for a switch
    fn cg_turns(&self) -> Element<'_, Msg> {
        let turns = &self.cg.turns;
        let chain = self.cg_chain(turns);
        let label = |s: String| text(s).size(14).color(col(TEXT)).width(180);
        let mut count = row![label(t!("Switches").into())].spacing(8).align_y(iced::Alignment::Center);
        count = count.push(self.cg_opt(HV_COUNT, t!("Auto").into(), *turns == Turns::Auto, CgMsg::Count(None)));
        for n in 1..=self.cg_chain(&Turns::Count(MOST)).len().max(1) {
            count = count.push(self.cg_opt(HV_COUNT + n as u32, n.to_string(), *turns == Turns::Count(n), CgMsg::Count(Some(n))));
        }
        let mut body = column![count].spacing(8);
        let mut csgo_now = self.cg.cfg.mode == Mode::ToCs2;
        let game = |csgo: bool| if csgo { ("CS:GO", TEAL) } else { ("CS2", WARN) };
        let flip = |csgo: bool| {
            let (name, c) = game(csgo);
            text(format!("→ {name}")).font(MONO_B).size(12).color(col(c))
        };
        for (m, c) in self.cg_sel().into_iter().enumerate() {
            let ticks = Self::cg_ticks(c);
            let (a, b) = self.cg_part(c.round, &ticks);
            let (name, color) = game(csgo_now);
            let mut r = row![label(format!("R{:02}", c.round)), text(name).font(MONO_B).size(12).color(col(color))].spacing(8).align_y(iced::Alignment::Center);
            let mut k = a;
            while k < b {
                // kills with one shot are one button
                let end = (k..b).find(|j| ticks[*j] != ticks[k]).unwrap_or(b);
                let at = (m, k - a);
                let here = chain.iter().find(|t| t.0 == at);
                if here.is_some_and(|t| t.1) {
                    csgo_now = !csgo_now;
                    r = r.push(flip(csgo_now));
                }
                let name = if end - k > 1 { t!("Kills {a}-{b}", a = k + 1, b = end) } else { t!("Kill {n}", n = k + 1) };
                r = r.push(self.cg_opt(HV_KILL + 64 * c.round + k as u32, name, here.is_some(), CgMsg::Turn(at)));
                if here.is_some_and(|t| !t.1) {
                    csgo_now = !csgo_now;
                    r = r.push(flip(csgo_now));
                }
                k = end;
            }
            body = body.push(r.wrap());
        }
        if matches!(turns, Turns::Kills(v) if v.len() > chain.len()) {
            body = body.push(text(t!("These kills are too close together, not every switch fits in.")).size(12).color(col(WARN)));
        }
        body.push(text(t!("The game changes on the marked kills, a click adds or removes a switch. Auto: one switch for every moment, spread evenly over the clip; a single one is close to the middle.")).size(12).color(col(DIM))).into()
    }

    fn cg_opt(&self, id: u32, label: String, on: bool, m: CgMsg) -> Element<'_, Msg> {
        let id = H::Cg(id);
        let h = if on { 0.0 } else { self.hv(id) };
        let sl = self.sel(id, on);
        let b = container(text(label).font(UI_M).size(13).color(mix(mix(col(TEXT), Color::WHITE, h), Color::WHITE, sl))).padding([8, 14]).style(move |_| container::Style {
            background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(ACC, 0.1), sl))),
            border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 10.0.into() },
            ..Default::default()
        });
        hoverable(b, id, Msg::Cg(m))
    }

    // ---- settings ----

    fn cg_settings(&self) -> Element<'_, Msg> {
        let c = &self.cg.cfg;
        let label = |s: &'static str| text(s).size(14).color(col(TEXT)).width(180);
        let line = |name: &'static str| row![label(name)].spacing(8).align_y(iced::Alignment::Center);
        let mut mode = line(t!("Games"));
        for (i, (m, name)) in [(Mode::ToCsgo, "CS2 → CS:GO"), (Mode::ToCs2, "CS:GO → CS2"), (Mode::Csgo, t!("CS:GO only"))].into_iter().enumerate() {
            mode = mode.push(self.cg_opt(HV_MODE + i as u32, name.into(), c.mode == m, CgMsg::Mode(m)));
        }
        let mut play = line(t!("They take turns"));
        for (i, (p, name)) in [(Play::One, t!("On chosen kills")), (Play::Every, t!("On every kill")), (Play::Split, t!("Split screen"))].into_iter().enumerate() {
            play = play.push(self.cg_opt(HV_PLAY + i as u32, name.into(), c.play == p, CgMsg::Play(p)));
        }
        let what = match (c.mode, c.play) {
            (Mode::ToCsgo, Play::One) => t!("The clip starts in CS2. When and how often it changes the game is chosen under the moments."),
            (Mode::ToCs2, Play::One) => t!("The clip starts in CS:GO. When and how often it changes the game is chosen under the moments."),
            (Mode::ToCsgo, Play::Every) => t!("The clip starts in CS2, and every kill flips the game. Takes longer: both games record the whole clip."),
            (Mode::ToCs2, Play::Every) => t!("The clip starts in CS:GO, and every kill flips the game. Takes longer: both games record the whole clip."),
            (_, Play::Split) if c.mode != Mode::Csgo => t!("One picture for both games: on one side of the line it is CS2, on the other CS:GO, and the line turns on every kill. Takes longer: both games record the whole clip."),
            _ => t!("The whole clip is recorded in CS:GO, without a transition."),
        };
        let flips = c.mode != Mode::Csgo && c.play != Play::Split;
        let time = line(t!("Time on the kill"))
            .push(self.cg_opt(HV_FREEZE, t!("Goes on").into(), !c.freeze, CgMsg::Freeze(false)))
            .push(self.cg_opt(HV_FREEZE + 1, t!("Stands still").into(), c.freeze, CgMsg::Freeze(true)));
        let hand = line(t!("Weapon"))
            .push(self.cg_opt(HV_HAND, t!("In the right hand").into(), c.right_hand, CgMsg::RightHand(true)))
            .push(self.cg_opt(HV_HAND + 1, t!("As in the demo").into(), !c.right_hand, CgMsg::RightHand(false)));
        let wide = |(w, h): (u32, u32)| w * 3 != h * 4;
        // the same place in the list of the other format
        let at = csgo::SIZES.iter().filter(|s| wide(**s) == wide(c.size)).position(|s| *s == c.size).unwrap_or(2);
        let of = |w: bool| csgo::SIZES.into_iter().filter(move |s| wide(*s) == w);
        let mut form = line(t!("Format"));
        for (i, (w, name)) in [(false, t!("4:3 stretched")), (true, "16:9")].into_iter().enumerate() {
            form = form.push(self.cg_opt(HV_FORM + i as u32, name.into(), wide(c.size) == w, CgMsg::Size(of(w).nth(at).unwrap_or(c.size))));
        }
        let mut size = line(t!("Resolution"));
        for (i, s) in of(wide(c.size)).enumerate() {
            size = size.push(self.cg_opt(HV_SIZE + i as u32, format!("{}x{}", s.0, s.1), c.size == s, CgMsg::Size(s)));
        }
        let mut fps = line("FPS");
        for (i, v) in csgo::RATES.into_iter().enumerate() {
            fps = fps.push(self.cg_opt(HV_FPS + i as u32, v.to_string(), c.fps == v, CgMsg::Fps(v)));
        }
        let quality = line(t!("Graphics"))
            .push(self.cg_opt(HV_Q, t!("Low, faster").into(), !c.hq, CgMsg::High(false)))
            .push(self.cg_opt(HV_Q + 1, t!("High").into(), c.hq, CgMsg::High(true)));
        let mut blur = row![label(t!("Motion blur"))].spacing(8).align_y(iced::Alignment::Center);
        for (i, (v, name)) in BLUR.into_iter().enumerate() {
            blur = blur.push(self.cg_opt(HV_BLUR + i as u32, clipforge_core::i18n::tr(name).into(), (c.blur - v).abs() < 0.05, CgMsg::Blur(v)));
        }
        let fine = slider(0.0..=4.0, c.blur, |v| Msg::Cg(CgMsg::Blur(v))).step(0.1_f32).height(20).style(crate::studio::slider_style);
        let body = column![
            mode,
            (c.mode != Mode::Csgo).then_some(play),
            text(what).size(12).color(col(DIM)),
            flips.then_some(time),
            hand,
            form,
            size,
            fps,
            (c.fps > csgo::FPS).then(|| text(t!("Twice as many frames: smoother and good for slow motion, but the render takes about twice as long and needs twice the disk space.")).size(12).color(col(DIM))),
            quality,
            text(t!("High raises the video settings of both games for the recording and puts yours back afterwards.")).size(12).color(col(DIM)),
            blur,
            row![Space::new().width(180), fine, text(format!("{:.1}", c.blur)).font(MONO_B).size(13).color(col(ACC))].spacing(8).align_y(iced::Alignment::Center),
        ]
        .spacing(10);
        let out = csgo::out_size(c.size);
        self.card(t!("Picture"), t!("video {w}x{h} · {fps} fps", w = out.0, h = out.1, fps = c.fps), body, Length::Fill)
    }

    // ---- transitions ----

    /// Every switch of the clip as a card with its transition, and the styles for the one that is picked
    fn cg_transitions(&self) -> Element<'_, Msg> {
        let c = &self.cg.cfg;
        let (chain, looks, which) = (self.cg_chain(&self.cg.turns), self.cg_looks(), self.cg_which());
        if chain.is_empty() || looks.len() != chain.len() {
            let text = text(t!("Pick a moment first: every switch of the clip gets a card here, and each one its own transition.")).size(13).color(col(DIM));
            return self.card(t!("Transitions"), "...".into(), text, Length::Fill);
        }
        let sel = self.cg_sel();
        let mine = |i: usize| c.styles.get(i).copied().flatten();
        let cards = chain.iter().zip(&looks).enumerate().map(|(i, (((m, k), before), look))| {
            let clip = sel.get(*m);
            let first = clip.map_or(0, |c| self.cg_part(c.round, &Self::cg_ticks(c)).0);
            let kill = first + k + 1;
            let place = if *before { t!("before kill {n}", n = kill) } else { t!("kill {n}", n = kill) };
            let place = format!("R{:02} · {place}", clip.map_or(0, |c| c.round));
            self.cg_switch(i, i == which, place, *look, mine(i))
        });
        // few cards are bigger
        let cards = crate::demo_view::grid(cards.collect(), chain.len().clamp(3, 4));
        let style = mine(which);
        let mut styles = row![self.cg_opt(HV_STYLE, t!("Auto").into(), style.is_none(), CgMsg::Style(None))].spacing(8);
        let mut names = vec![(t!("Auto"), t!("The app picks one that isn't in the clip yet"))];
        for (i, (s, name, what)) in STYLES.into_iter().enumerate() {
            names.push((clipforge_core::i18n::tr(name), clipforge_core::i18n::tr(what)));
            styles = styles.push(self.cg_opt(HV_STYLE + 1 + i as u32, clipforge_core::i18n::tr(name).into(), style == Some(s), CgMsg::Style(Some(s))));
        }
        let title = text(t!("Switch {n}", n = which + 1)).font(UI_M).size(14).color(col(TEXT)).width(Length::Shrink);
        let mut body = column![cards, row![container(title).padding(Padding { top: 8.0, right: 10.0, ..Padding::ZERO }), self.peek(styles.width(Length::Fill).wrap(), names)].spacing(8)].spacing(14);
        if style.is_some_and(|s| s != looks[which]) {
            body = body.push(text(t!("The next kill comes too soon for this transition, a shorter one takes its place.")).size(12).color(col(WARN)));
        }
        if chain.len() > 1 {
            let same = self.cg_btn(HV_SAME, t!("This one everywhere"), CgMsg::SameStyle);
            let mix = self.cg_btn(HV_MIX, t!("Different everywhere"), CgMsg::MixStyles);
            body = body.push(row![text(t!("Click a switch and choose how the games change there.")).size(12).color(col(DIM)).width(Length::Fill), same, mix].spacing(8).align_y(iced::Alignment::Center));
        }
        let meta = clipforge_core::i18n::plural(chain.len() as u64, "{n} switch", "{n} switches");
        self.card(t!("Transitions"), meta, body, Length::Fill)
    }

    fn cg_switch(&self, i: usize, on: bool, place: String, look: Style, mine: Option<Style>) -> Element<'_, Msg> {
        let id = H::Cg(HV_WHICH + i as u32);
        let (h, sl) = (self.hv(id), self.sel(id, on));
        let (from, to) = if (self.cg.cfg.mode == Mode::ToCsgo) == (i % 2 == 0) { ("CS2", "CS:GO") } else { ("CS:GO", "CS2") };
        let name = clipforge_core::i18n::tr(STYLES[crate::style_peek::button(look).max(1) - 1].1);
        let pic: Element<Msg> = match self.card_shot(i, look) {
            Some(p) => image(p).width(Length::Fill).content_fit(iced::ContentFit::Contain).border_radius(iced::border::top(9.0)).into(),
            None => Space::new().height(120).into(),
        };
        let number = container(text((i + 1).to_string()).font(MONO_B).size(12).color(Color::WHITE)).padding([3, 9]).style(move |_| container::Style {
            background: Some(Background::Color(mix(ca(0x05070a, 0.75), col(ACC), sl))),
            border: Border { radius: 7.0.into(), ..Default::default() },
            ..Default::default()
        });
        let mut line = row![text(name).font(UI_M).size(14).color(mix(col(TEXT), Color::WHITE, h.max(sl)))].spacing(8).align_y(iced::Alignment::Center);
        if mine != Some(look) {
            line = line.push(text(t!("auto")).font(MONO).size(10.5).color(col(ACC)));
        }
        let about = column![line, text(format!("{from} → {to}")).font(MONO).size(11).color(col(TEAL)), text(place).font(MONO).size(11).color(col(DIM))].spacing(4);
        let card = container(column![stack![pic, container(number).padding(8)], container(about).padding([10, 12])]).width(Length::Fill).padding(1).clip(true).style(move |_| container::Style {
            background: Some(Background::Color(mix(white(0.02 + 0.03 * h), ca(ACC, 0.09), sl))),
            border: Border { color: mix(mix(col(LINE_HI), white(0.22), h), ca(ACC, 0.9), sl), width: 1.0, radius: 10.0.into() },
            ..Default::default()
        });
        let card = hoverable(card, id, Msg::Cg(CgMsg::Which(i)));
        let peek = |s| Msg::Peek(crate::style_peek::PeekMsg::Card(i, s));
        iced::widget::mouse_area(card).on_enter(peek(Some(look))).on_exit(peek(None)).into()
    }

    // ---- start ----

    fn cg_launch(&self) -> Element<'_, Msg> {
        let c = &self.cg;
        let sel = self.cg_sel();
        let picked = self.cg_picked().map(|p| p.0).unwrap_or_default();
        let pct = match c.run {
            Some(run) => percent(run, c.moment, c.cfg.mode),
            None if c.result.is_some() => 100.0,
            None => 0.0,
        };
        let state = match c.run {
            Some((s, ..)) => state_name(s, c.moment),
            None if c.result.is_some() => t!("done").to_string(),
            None => t!("waiting").to_string(),
        };
        let mut info = row![text(if sel.is_empty() { t!("no moment picked").to_string() } else { sel.iter().map(|m| format!("R{:02} · {}K", m.round, m.kill_ticks.len())).collect::<Vec<_>>().join(" + ") }).font(MONO).size(13).color(col(TEXT))].spacing(16);
        if !picked.is_empty() {
            let lengths: Vec<f64> = picked.iter().map(|m| csgo::length(m)).collect();
            // the games start again for every moment
            let time = lengths.iter().map(|l| seconds(&c.cfg, *l)).sum::<f64>();
            info = info.push(text(t!("clip {len}, render ≈ {time}", len = fmt_dur(lengths.iter().sum()), time = fmt_dur(time))).font(MONO).size(13).color(col(DIM)));
        }
        info = info.push(space::horizontal()).push(text(state).font(MONO_B).size(13).color(col(ACC)));
        let ready = c.st.as_ref().is_some_and(|s| s.ready()) && c.inst.is_none();
        let can = ready && !picked.is_empty() && map_info(&self.bc_map()).is_some();
        let mut btns = row![].spacing(8).align_y(iced::Alignment::Center);
        if c.run.is_some() {
            btns = btns.push(self.ghost_btn(H::Cg(HV_STOP), t!("Stop").into(), Msg::Cg(CgMsg::Stop)));
        } else {
            if let Some(f) = &c.result {
                btns = btns.push(self.ghost_btn(H::Cg(HV_SHOW), t!("Show file").into(), Msg::Cg(CgMsg::Reveal(f.clone()))));
                btns = btns.push(self.ghost_btn(H::Cg(HV_GALLERY), t!("To highlights").into(), Msg::Tab(crate::tab::HIGHLIGHTS)));
            }
            btns = btns.push(self.go_btn(H::Cg(HV_GO), t!("Make the clip").into(), can, Msg::Cg(CgMsg::Start)));
        }
        let mut body = column![
            info,
            bar(pct / 100.0, 6.0),
            row![text(format!("{pct:.0}%")).font(MONO).size(11.5).color(col(DIM)), space::horizontal(), btns].align_y(iced::Alignment::Center),
            text(match c.cfg.mode {
            Mode::Csgo => t!("CS:GO opens by itself. Close both games before you start and don't play until the clip is ready."),
            _ => t!("CS2 and then CS:GO open by themselves, once for every moment. Close both games before you start and don't play until the clip is ready."),
        }).size(12).color(col(DIM)),
        ]
        .spacing(12);
        if let Some(w) = &c.warn {
            body = body.push(text(w.clone()).font(MONO).size(12).color(col(WARN)));
        }
        if let Some(e) = &c.err {
            body = body.push(text(e.clone()).font(MONO).size(12).color(col(RED)));
        }
        container(body).padding([20, 22]).width(Length::Fill).style(|_| crate::card_style(1.0, 0.0)).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skins_view::{Kind, SkMsg};
    use clipforge_core::demo::{Parsed, Player};
    use clipforge_core::skins::{Finish, Item, Scan};
    use iced::advanced::renderer::Headless;
    use iced::{Point, Renderer, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    fn app() -> App {
        let mut app = App::new().0;
        let clip = |round, kill_ticks: Vec<i64>| Clip { steamid: "1".into(), round, kills: kill_ticks.len() as u32, hs: 1, kind: "multi".into(), start: 1000, end: 2200, kill_ticks, ..Default::default() };
        app.demo.parsed = Some(Parsed {
            path: "test.dem".into(),
            players: ["Player one", "Player two"].iter().enumerate().map(|(i, n)| Player { id: (i + 1).to_string(), name: n.to_string(), kills: 20, slot: None }).collect(),
            clips: vec![clip(4, vec![1384, 1476, 1576, 3200]), clip(9, vec![1384, 1384])],
            ..Default::default()
        });
        app.demo.info = Some(serde_json::json!({ "map": "de_dust2" }));
        app.demo.player = Some("1".into());
        app.cg = CgUi { cfg: Cfg::default(), ..CgUi::default() };
        app.cg.st = Some(install::Status { csgo: Some("C:/game".into()), metamod: true, sourcemod: true, plugin: true });
        app.cg.pick = Some((app.cg_key(), vec![4]));
        app.tab = crate::tab::CSGO;
        drop(app.music_enter());
        // the page has finished coming in
        app.now = app.shown + Duration::from_secs(3);
        app
    }

    /// Every control of the page is there and one click does one thing.
    /// CLIPFORGE_PAGE=<png> also saves a picture of the page and of the skin picker, with real skins
    #[test]
    fn page_reacts_to_the_mouse() {
        let mut app = app();
        // the player's own skins: Redline is in CS:GO, Wintergreen isn't
        let item = |def, paint| Item { def, class: "CWeapon".into(), finish: Some(Finish { paint, seed: 1, wear: 0.1 }) };
        let page = std::env::var("CLIPFORGE_PAGE").ok();
        app.sk_test(Scan { weapons: vec![item(7, 1283), item(9, 279)], knives: vec![item(507, 418)], gloves: Some(item(5030, 10037)) }, page.is_some());
        app.now = app.shown + Duration::from_secs(3);
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let (w, h) = (1180, 3100);
        let mut ui = UserInterface::build(app.csgo_page(), Size::new(w as f32, h as f32), Cache::new(), &mut r);
        let mut seen = std::collections::BTreeSet::new();
        for y in (6..h).step_by(12) {
            for x in (6..w).step_by(14) {
                let at = Point::new(x as f32, y as f32);
                let left = mouse::Button::Left;
                let mut out = Vec::new();
                for e in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(left), mouse::Event::ButtonReleased(left)] {
                    ui.update(&[iced::Event::Mouse(e)], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut out);
                }
                let hits: Vec<String> = out.iter().filter_map(|m| match m {
                    Msg::Cg(m) => Some(format!("{m:?}")),
                    Msg::Skin(m) => Some(format!("{m:?}")),
                    _ => None,
                }).collect();
                assert!(hits.len() <= 1, "{hits:?} at {x},{y}");
                seen.extend(hits);
            }
        }
        for want in ["Browse", "Check", "Remove", "Pick(4)", "Pick(9)", "Part(4, 0, 3)", "Part(4, 3, 4)", "Part(4, 0, 4)", "Count(None)", "Count(Some(1))", "Count(Some(2))", "Turn((0, 0))", "Turn((0, 2))", "High(false)", "High(true)", "Blur(0.0)", "Blur(2.5)", "Start",
            "Play(One)", "Play(Every)", "Play(Split)", "Freeze(false)", "Freeze(true)", "Style(None)", "Style(Some(Build))", "Style(Some(Cubes))", "Which(0)",
            "Mode(ToCsgo)", "Mode(ToCs2)", "Mode(Csgo)", "Size((960, 720))", "Size((1440, 1080))", "Size((1920, 1080))", "Demos(true)",
            "Open(Weapon(7))", "Swap(Weapon(7))", "Open(Weapon(9))", "Open(Knife)", "Open(Gloves)"] {
            assert!(seen.contains(want), "{want} in {seen:?}");
        }
        assert!(!seen.contains("Swap(Weapon(9))"), "CS:GO has this skin");
        drop(ui);
        // without the mods the page offers to install them and doesn't start
        app.cg.st = Some(install::Status { csgo: Some("C:/game".into()), ..Default::default() });
        let demo = |file: &str, map: &str| -> clipforge_core::archive::Demo {
            serde_json::from_value(serde_json::json!({ "path": file, "file": file, "clips": 5, "info": { "map": map, "score": "13:9" } })).unwrap()
        };
        app.arc.list = vec![demo("one.dem", "de_mirage"), demo("two.dem", "de_inferno"), demo("new_map.dem", "de_grail")];
        if std::env::var("CLIPFORGE_DEMOS").is_ok() {
            app.cg.demos = Some("test.dem".into());
        }
        if let Some(out) = page {
            // CLIPFORGE_PLAY=every|split shows these settings, with a track
            if let Ok(p) = std::env::var("CLIPFORGE_PLAY") {
                app.cg.cfg.play = serde_json::from_value(p.into()).unwrap();
                app.cg.cfg.music = Some(serde_json::from_value(serde_json::json!({ "title": "A song", "artist": "Somebody", "secs": 180.0 })).unwrap());
                app.mus_test();
                // the pills have moved to the new settings
                drop(app.csgo_page());
                app.now += Duration::from_secs(3);
            }
            // CLIPFORGE_BOTH=1: with both rounds
            if std::env::var_os("CLIPFORGE_BOTH").is_some() {
                drop(app.cg_update(CgMsg::Pick(9)));
                drop(app.csgo_page());
                app.now += Duration::from_secs(3);
            }
            if std::env::var("CLIPFORGE_LANG").is_ok_and(|l| l == "ru") {
                clipforge_core::i18n::set(clipforge_core::i18n::Lang::Ru);
            }
            let mut ui = UserInterface::build(app.csgo_page(), Size::new(w as f32, h as f32), Cache::new(), &mut r);
            ui.draw(&mut r, &iced::Theme::Dark, &iced::advanced::renderer::Style { text_color: col(TEXT) }, mouse::Cursor::Unavailable);
            let px = r.screenshot(Size::new(w, h), 1.0, col(crate::BG));
            ::image::RgbaImage::from_raw(w, h, px).unwrap().save(&out).unwrap();
            drop(ui);
            for (n, m) in [("swap", SkMsg::Swap(Kind::Weapon(7))), ("knife", SkMsg::Open(Kind::Knife))] {
                app.sk_test_open(m);
                let (w, h) = (1100, 800);
                let mut ui = UserInterface::build(app.skin_picker().unwrap(), Size::new(w as f32, h as f32), Cache::new(), &mut r);
                ui.draw(&mut r, &iced::Theme::Dark, &iced::advanced::renderer::Style { text_color: col(TEXT) }, mouse::Cursor::Unavailable);
                let px = r.screenshot(Size::new(w, h), 1.0, col(crate::BG));
                ::image::RgbaImage::from_raw(w, h, px).unwrap().save(out.replace(".png", &format!("_{n}.png"))).unwrap();
            }
        }
    }

    /// Two rounds in one clip: they are picked one after another, the switches are chosen by number and by clicking the kills
    #[test]
    fn several_moments_and_switches() {
        let mut app = app();
        let send = |app: &mut App, m| drop(app.cg_update(m));
        let games = |app: &App| app.cg_chain(&app.cg.turns).into_iter().map(|k| k.0).collect::<Vec<_>>();
        assert_eq!(app.cg_picked().unwrap().0, [vec![1384, 1476, 1576]]);
        assert_eq!(games(&app).len(), 1);
        send(&mut app, CgMsg::Pick(9));
        assert_eq!(app.cg_picked().unwrap().0, [vec![1384, 1476, 1576], vec![1384, 1384]]);
        // there and back
        let auto = games(&app);
        assert!(auto.len() == 2 && auto[0].0 == 0 && auto[1].0 == 1, "{auto:?}");
        send(&mut app, CgMsg::Count(Some(1)));
        assert_eq!(games(&app).len(), 1);
        send(&mut app, CgMsg::Count(None));
        // the kill gets a switch, then it goes again
        let free = (0..3).map(|k| (0, k)).find(|k| !auto.contains(k)).unwrap();
        send(&mut app, CgMsg::Turn(free));
        assert_eq!(games(&app).len(), 3);
        send(&mut app, CgMsg::Turn(free));
        assert_eq!(games(&app), auto);
        // every switch has its own transition
        let cfg = app.cg.cfg.clone();
        app.cg.which = 1;
        assert_eq!(app.cg_which(), 1);
        app.cg.cfg = cfg;
        // a transition stays with its kill when another switch comes before it, and goes to all of them with one click
        let first = games(&app)[0];
        assert!(first.1 > 0, "{first:?}");
        app.cg.which = 0;
        send(&mut app, CgMsg::Style(Some(Style::Cubes)));
        send(&mut app, CgMsg::Turn((0, 0)));
        assert_eq!((games(&app)[1], app.cg_looks()[1]), (first, Style::Cubes));
        app.cg.which = 1;
        send(&mut app, CgMsg::SameStyle);
        assert_eq!(app.cg.cfg.styles, vec![Some(Style::Cubes); 3]);
        send(&mut app, CgMsg::MixStyles);
        send(&mut app, CgMsg::Turn((0, 0)));
        // the other round is out again, and so are its switches
        send(&mut app, CgMsg::Pick(9));
        assert_eq!((app.cg_picked().unwrap().0.len(), games(&app).len(), app.cg_which()), (1, 1, 0));
        send(&mut app, CgMsg::Pick(4));
        assert!(app.cg_picked().is_none());
    }

    /// The preview opens over the style under the mouse, tells which one it is and closes behind the mouse.
    /// CLIPFORGE_PEEK=<png> saves pictures of it
    #[test]
    fn a_switch_plays_its_transition_under_the_mouse() {
        use crate::style_peek::PeekMsg::{Card, Over};
        let mut app = app();
        let still = app.card_shot(0, Style::Build).unwrap().id();
        let plays = |app: &crate::App, i| app.card_shot(i, Style::Build).unwrap().id() != still;
        // from a button to the card: the button may report last
        for m in [Over(Some(2)), Card(0, Some(Style::Build)), Over(None)] {
            drop(app.peek_update(m));
        }
        app.peek_shot(3);
        assert!(plays(&app, 0) && !plays(&app, 1));
        // on to the next card: the first one may report last
        drop(app.peek_update(Card(1, Some(Style::Build))));
        drop(app.peek_update(Card(0, None)));
        assert!(!plays(&app, 0) && plays(&app, 1));
        drop(app.peek_update(Card(1, None)));
        assert!(!plays(&app, 1));
    }

    #[test]
    fn styles_show_themselves_under_the_mouse() {
        use crate::style_peek::PeekMsg;
        let mut app = app();
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let (w, h) = (1180, 3100);
        let size = Size::new(w as f32, h as f32);
        let mut ui = UserInterface::build(app.csgo_page(), size, Cache::new(), &mut r);
        let mut over = Vec::new();
        for y in (6..h).step_by(8) {
            for x in (6..w).step_by(8) {
                let at = Point::new(x as f32, y as f32);
                let mut out = Vec::new();
                ui.update(&[iced::Event::Mouse(mouse::Event::CursorMoved { position: at })], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut out);
                over.extend(out.into_iter().filter_map(|m| if let Msg::Peek(PeekMsg::Over(i)) = m { Some((i, at)) } else { None }));
            }
        }
        for i in 0..6 {
            assert!(over.iter().any(|o| o.0 == Some(i)), "{i} in {over:?}");
        }
        assert_eq!(over.last().unwrap().0, None);
        let mut cache = ui.into_cache();
        let Ok(out) = std::env::var("CLIPFORGE_PEEK") else { return };
        if std::env::var("CLIPFORGE_LANG").is_ok_and(|l| l == "ru") {
            clipforge_core::i18n::set(clipforge_core::i18n::Lang::Ru);
        }
        let mut t = std::time::Instant::now();
        for (i, k) in [(4, 71 + 50 + 56 + 20), (5, 71 + 50 + 56 + 51 + 17), (0, 95)] {
            app.peek_shot(k);
            // the row may have other widths in this language: look for the button again
            let mut ui = UserInterface::build(app.csgo_page(), size, cache, &mut r);
            let mut at = over.iter().find(|o| o.0 == Some(i)).unwrap().1 + iced::Vector::new(6.0, 6.0);
            for _ in 0..80 {
                let mut out = Vec::new();
                ui.update(&[iced::Event::Mouse(mouse::Event::CursorMoved { position: at })], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut out);
                if out.iter().any(|m| matches!(m, Msg::Peek(PeekMsg::Over(Some(j))) if *j == i)) { break; }
                at.x += 8.0;
            }
            for _ in 0..60 {
                t += Duration::from_millis(16);
                ui.update(&[iced::Event::Window(iced::window::Event::RedrawRequested(t))], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut Vec::new());
            }
            cache = ui.into_cache();
            let mut ui = UserInterface::build(app.csgo_page(), size, cache, &mut r);
            // what floats is laid out with the first event
            ui.update(&[iced::Event::Window(iced::window::Event::RedrawRequested(t))], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut Vec::new());
            ui.draw(&mut r, &iced::Theme::Dark, &iced::advanced::renderer::Style { text_color: col(TEXT) }, mouse::Cursor::Available(at));
            let px = r.screenshot(Size::new(w, h), 1.0, col(crate::BG));
            let y = (at.y as u32).saturating_sub(380);
            let pic = ::image::RgbaImage::from_raw(w, h, px).unwrap();
            ::image::imageops::crop_imm(&pic, 0, y, w, 480).to_image().save(out.replace(".png", &format!("_{i}.png"))).unwrap();
            cache = ui.into_cache();
        }
    }
}
