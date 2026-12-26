// Bodycam tab: a demo moment is rendered in Unreal Engine 5 as body-worn camera footage.
// The backend is core::bodycam (status, install from the user's own CS2, render). Demo and player are
// shared with the Demo tab. Render and install progress comes from a background thread into a queue
// that the window drains on a timer.
use crate::{App, H, Msg, blocking, ca, col, fade, home, mix, white};
use crate::{ACC, DIM, HEAD, LINE, LINE_HI, MONO, MONO_B, RED, TEAL, TEXT, UI_M, WARN};
use clipforge_core::bodycam::{self, Cfg, Ev, Job, Status};
use clipforge_core::bodycam::install::{self as inst, InstallInfo, InstallJob};
use clipforge_core::demo::Clip;
use iced::widget::{Space, column, container, image, mouse_area, row, slider, space, stack, text};
use iced::{Background, Border, Color, Element, Gradient, Length, Padding, Radians, Task, mouse};
use iced::gradient::Linear;
use std::f32::consts::PI;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// app version: the installed project gets fresh scripts when it changes
const VER: &str = env!("CARGO_PKG_VERSION");

// maps in pool order; ready ones have a level in the project (core::bodycam::MAPS)
const POOL: [&str; 8] = ["de_dust2", "de_mirage", "de_inferno", "de_nuke", "de_ancient", "de_anubis", "de_train", "de_overpass"];
const SUPPORTED: [&str; 2] = ["de_dust2", "de_mirage"];
// measured 2026-12-05 on an RX 9070 GRE 12 GB: final 0.42 s/frame, scene ~30 s, warm-up ~15 s, assembly ~1 min
const SEC_DRAFT: f64 = 0.15;
const SEC_FINAL: f64 = 0.42;
const OVERHEAD_S: f64 = 110.0;
// final took ~11.7 of 12.2 GB of VRAM and ~9.5 GB of RAM
const VRAM_FINAL_GB: f64 = 11.5;
const VRAM_DRAFT_GB: f64 = 7.5;
const RAM_OK_GB: f64 = 31.0;
const RAM_MIN_GB: f64 = 15.0;
// MB per PNG frame: final 3072×1728, draft 1920×1080
const MB_DRAFT: f64 = 3.0;
const MB_FINAL: f64 = 7.6;
const MIN_FREE_GB: f64 = 20.0;
const EPIC_UE: &str = "com.epicgames.launcher://ue";
const EPIC_DOWNLOAD: &str = "https://store.epicgames.com/download";

/// Install stages: key (as in core::bodycam::install), name and roughly how long it takes
const INSTALL: [(&str, &str, &str); 9] = [
    ("copy", "Copying the CS2Cine project", "a few seconds"),
    ("blender", "Downloading Blender", "portable, ~430 MB · ~2 min - converts the CS2 models"),
    ("map", "Building Dust2 from your CS2", "~2 GB · ~10 min"),
    ("hands", "Hands and weapons: every gun and the knife", "~8 GB · ~15 min"),
    ("nades", "Grenades and bomb: models and hands", "~200 MB · ~2 min"),
    ("agents", "Enemy models", "~1 GB · ~2 min"),
    ("rain", "Cinematic / after rain style", "Poly Haven CC0 textures ~100 MB · ~1 min"),
    ("mirage", "Building Mirage from your CS2", "~2 GB · ~15 min, together with the after-rain style"),
    ("shaders", "Test render and shader warm-up", "~1–5 min, once"),
];

fn stage_name(s: &str) -> &'static str {
    match s {
        "export" => t!("Reading the moment from the demo"),
        "scene" => t!("Building the scene in Unreal Engine"),
        "warmup" => t!("Warming up shaders and lighting"),
        "render" => t!("Rendering frames"),
        "fix" => t!("Checking frames"),
        "sound" => t!("Mixing gunshot sounds"),
        "encode" => t!("Building the video"),
        "done" => t!("Done"),
        _ => "",
    }
}

// hover ids: H::Bc(..)
const HV_CHECK: u32 = 1;
const HV_ENGINE: u32 = 2;
const HV_ENGINE_AUTO: u32 = 3;
const HV_PROJECT: u32 = 4;
const HV_PROJECT_AUTO: u32 = 5;
const HV_GO: u32 = 6;
const HV_STOP: u32 = 7;
const HV_SHOW: u32 = 8;
const HV_GALLERY: u32 = 9;
const HV_DEMO: u32 = 10;
const HV_EPIC: u32 = 11;
const HV_EPIC_DL: u32 = 12;
const HV_INSTALL: u32 = 13;
const HV_UPDATE: u32 = 14;
const HV_DRAFT: u32 = 15;
const HV_MAPFIX: u32 = 16;
const HV_Q: u32 = 20; // +0/+1
const HV_DRIVE: u32 = 30; // +i
const HV_ARCH: u32 = 100; // +i
const HV_PLAYER: u32 = 200; // +i
const HV_MO: u32 = 1000; // + round

/// Events from the render and install background threads
#[derive(Debug, Clone)]
enum BEv {
    Prog(&'static str, u64, u64),
    Warn(String),
    Done(Result<String, String>),
    Inst(&'static str, u64, u64),
    InstDone(Result<String, String>),
}

static QUEUE: Mutex<Vec<BEv>> = Mutex::new(Vec::new());

fn push(e: BEv) {
    if let Ok(mut q) = QUEUE.lock() {
        q.push(e);
    }
}

#[derive(Debug, Clone)]
pub enum BMsg {
    /// entered the tab or came back to the window: recheck what's installed
    Enter,
    Status(Box<Status>),
    Info(Box<InstallInfo>),
    Check,
    /// pick the engine folder (0) or the .uproject (1)
    Browse(u8),
    Browsed(u8, Option<String>),
    /// search on our own again
    Auto(u8),
    Quality(&'static str),
    Shake(f64),
    Drive(String),
    Pick(u32),
    Start,
    Stop,
    Poll,
    InstStart,
    InstStop,
    Url(&'static str),
    ShowUpdate,
    Reveal(String),
}

/// Render in progress: stage, frames and the time left estimate
struct Run {
    stage: &'static str,
    done: u64,
    total: u64,
    r0: Option<Instant>,
    eta: Option<f64>,
}

pub struct BcUi {
    cfg: Cfg,
    st: Option<Status>,
    checking: bool,
    info: Option<InstallInfo>,
    run: Option<Run>,
    result: Option<String>,
    err: Option<String>,
    warn: Option<String>,
    /// install in progress: stage, done, total
    inst: Option<(&'static str, u64, u64)>,
    inst_err: Option<String>,
    show_update: bool,
    /// picked round, for the "demo|player" pair; reset when that changes
    pick: Option<(String, u32)>,
}

impl Default for BcUi {
    fn default() -> Self {
        BcUi {
            cfg: bodycam::load_cfg(),
            st: None,
            checking: false,
            info: None,
            run: None,
            result: None,
            err: None,
            warn: None,
            inst: None,
            inst_err: None,
            show_update: false,
            pick: None,
        }
    }
}

/// ok / warn / bad
#[derive(Clone, Copy, PartialEq)]
enum Lv {
    Ok,
    Warn,
    Bad,
}

impl Lv {
    fn color(self) -> Color {
        match self {
            Lv::Ok => col(TEAL),
            Lv::Warn => col(WARN),
            Lv::Bad => col(RED),
        }
    }
    fn tag(self) -> &'static str {
        match self {
            Lv::Ok => t!("OK"),
            Lv::Warn => t!("WARNING"),
            Lv::Bad => t!("NEEDED"),
        }
    }
}

struct Reqs {
    engine: Lv,
    project: Lv,
    hands: Lv,
    agents: Lv,
    gpu: Lv,
    ram: Lv,
    disk: Lv,
    ffmpeg: Lv,
    editor: Lv,
}

impl Reqs {
    fn all(&self) -> [Lv; 9] {
        [self.engine, self.project, self.hands, self.agents, self.gpu, self.ram, self.disk, self.ffmpeg, self.editor]
    }
    /// the render won't start without this
    fn blocking(&self) -> bool {
        [self.engine, self.project, self.hands, self.ffmpeg].contains(&Lv::Bad)
    }
}

pub(crate) fn fmt_dur(s: f64) -> String {
    if s >= 60.0 { t!("{m} min {s} s", m = (s / 60.0).floor(), s = format!("{:02}", (s % 60.0).round() as u32)) } else { t!("{n} s", n = s.round()) }
}

fn file_name(p: &str) -> &str {
    p.rsplit(['\\', '/']).next().unwrap_or(p)
}

fn frames_of(c: &Clip) -> u64 {
    ((c.end - c.start) as f64 / 64.0 * 30.0).round() as u64 + 1
}

impl App {
    fn bc_status(&mut self) -> Task<Msg> {
        let (e, p, h) = (self.bc.cfg.engine.clone(), self.bc.cfg.project.clone(), self.settings.paths.hlae.clone());
        Task::perform(blocking(move || bodycam::status(&e, &p, &h, VER)), |s| Msg::Bc(BMsg::Status(Box::new(s))))
    }

    fn bc_info(&self) -> Task<Msg> {
        let (d, cs2) = (self.bc.cfg.install_dir.clone(), self.settings.paths.cs2.clone());
        Task::perform(blocking(move || inst::info(&d, &cs2, VER)), |i| Msg::Bc(BMsg::Info(Box::new(i))))
    }

    pub(crate) fn bc_enter(&mut self) -> Task<Msg> {
        Task::batch([self.bc_status(), self.bc_info()])
    }

    pub(crate) fn bc_sub(&self) -> Option<iced::Subscription<Msg>> {
        (self.bc.run.is_some() || self.bc.inst.is_some()).then(|| iced::time::every(Duration::from_millis(250)).map(|_| Msg::Bc(BMsg::Poll)))
    }

    fn bc_save(&self) {
        bodycam::save_cfg(&self.bc.cfg);
    }

    /// Map of the open demo (from the dossier or the archive)
    pub(crate) fn bc_map(&self) -> String {
        if let Some(m) = self.demo_info().and_then(|i| i["map"].as_str()) {
            return m.to_string();
        }
        let Some(p) = self.demo.parsed.as_ref().filter(|_| self.demo.opening.is_none()) else { return String::new() };
        self.arc.list.iter().find(|a| a.path.eq_ignore_ascii_case(&p.path)).map(|a| a.map().to_string()).unwrap_or_default()
    }

    fn bc_key(&self) -> String {
        format!("{}|{}", self.demo.parsed.as_ref().map_or("", |p| p.path.as_str()), self.demo_player().unwrap_or_default())
    }

    /// The chosen player's moments by round
    pub(crate) fn bc_clips(&self) -> Vec<&Clip> {
        let (Some(p), Some(id)) = (self.demo.parsed.as_ref().filter(|_| self.demo.opening.is_none()), self.demo_player()) else { return vec![] };
        let mut v: Vec<&Clip> = p.clips.iter().filter(|c| c.steamid == id).collect();
        v.sort_by_key(|c| c.round);
        v
    }

    fn bc_sel(&self) -> Option<&Clip> {
        let key = self.bc_key();
        let r = self.bc.pick.as_ref().filter(|(k, _)| *k == key)?.1;
        self.bc_clips().into_iter().find(|c| c.round == r)
    }

    fn bc_need_gb(&self) -> f64 {
        let n = self.bc_sel().map_or(0, frames_of) as f64;
        n * if self.bc.cfg.quality == "draft" { MB_DRAFT } else { MB_FINAL } / 1000.0 + 1.0
    }

    fn bc_reqs(&self) -> Option<Reqs> {
        let st = self.bc.st.as_ref()?;
        let need = self.bc_need_gb();
        let ver_ok = st.engine.is_some() && st.engine_ver.as_deref() == Some(st.need_ver);
        Some(Reqs {
            engine: if st.engine.is_none() { Lv::Bad } else if ver_ok { Lv::Ok } else { Lv::Warn },
            project: if st.project.is_some() && st.scripts { Lv::Ok } else { Lv::Bad },
            hands: if st.vm { Lv::Ok } else { Lv::Bad },
            agents: if st.agents { Lv::Ok } else { Lv::Warn },
            gpu: match st.vram_gb {
                None => Lv::Warn,
                Some(v) if v >= VRAM_FINAL_GB => Lv::Ok,
                Some(v) if v >= VRAM_DRAFT_GB => Lv::Warn,
                _ => Lv::Bad,
            },
            ram: match st.ram_gb {
                None => Lv::Warn,
                Some(v) if v >= RAM_OK_GB => Lv::Ok,
                Some(v) if v >= RAM_MIN_GB => Lv::Warn,
                _ => Lv::Bad,
            },
            disk: match st.free_gb {
                None => Lv::Warn,
                Some(v) if v >= need.max(8.0) => Lv::Ok,
                Some(v) if v >= need => Lv::Warn,
                _ => Lv::Bad,
            },
            ffmpeg: if st.ffmpeg { Lv::Ok } else { Lv::Bad },
            editor: if st.editor_open { Lv::Warn } else { Lv::Ok },
        })
    }

    /// The install block shows while the engine, project, hands, enemies or Dust2 are missing, and while it runs
    fn bc_need_install(&self) -> bool {
        let Some(st) = &self.bc.st else { return false };
        self.bc.inst.is_some()
            || (self.bc.show_update && !st.update.is_empty())
            || st.engine.is_none()
            || !(st.project.is_some() && st.scripts)
            || !st.vm
            || !st.agents
            || !st.maps.iter().any(|m| m == "de_dust2")
    }

    pub(crate) fn bc_update(&mut self, m: BMsg) -> Task<Msg> {
        self.now = Instant::now();
        match m {
            BMsg::Enter => return self.bc_enter(),
            BMsg::Status(s) => {
                self.bc.checking = false;
                self.bc.st = Some(*s);
            }
            BMsg::Info(i) => {
                // default drive: not the system one, the one with the most free space
                if self.bc.cfg.install_dir.is_empty() && !i.drives.is_empty() {
                    let mut d = i.drives.clone();
                    d.sort_by(|a, b| (a.root == "C:\\").cmp(&(b.root == "C:\\")).then(b.free_gb.total_cmp(&a.free_gb)));
                    self.bc.cfg.install_dir = format!("{}clipforge", d[0].root);
                    self.bc_save();
                    self.bc.info = Some(*i);
                    return self.bc_info();
                }
                self.bc.info = Some(*i);
            }
            BMsg::Check => {
                self.bc.checking = true;
                return self.bc_enter();
            }
            BMsg::Browse(k) => {
                return Task::perform(
                    blocking(move || {
                        let d = rfd::FileDialog::new();
                        let p = if k == 0 {
                            d.set_title(t!("Unreal Engine folder (UE_5.8)")).pick_folder()
                        } else {
                            d.set_title("CS2Cine.uproject").add_filter("Unreal project", &["uproject"]).pick_file()
                        };
                        p.map(|p| p.to_string_lossy().into_owned())
                    }),
                    move |p| Msg::Bc(BMsg::Browsed(k, p)),
                );
            }
            BMsg::Browsed(k, Some(p)) => {
                if k == 0 { self.bc.cfg.engine = p } else { self.bc.cfg.project = p }
                self.bc_save();
                return self.bc_status();
            }
            BMsg::Browsed(_, None) => {}
            BMsg::Auto(k) => {
                if k == 0 { self.bc.cfg.engine.clear() } else { self.bc.cfg.project.clear() }
                self.bc_save();
                return self.bc_status();
            }
            BMsg::Quality(q) => {
                self.bc.cfg.quality = q.into();
                self.bc_save();
            }
            BMsg::Shake(v) => {
                self.bc.cfg.shake = (v * 10.0).round() / 10.0;
                self.bc_save();
            }
            BMsg::Drive(root) => {
                self.bc.cfg.install_dir = format!("{root}clipforge");
                self.bc_save();
                return self.bc_info();
            }
            BMsg::Pick(r) => self.bc.pick = Some((self.bc_key(), r)),
            BMsg::Start => return self.bc_start(),
            BMsg::Stop => bodycam::cancel(),
            BMsg::InstStart => return self.bc_install(),
            BMsg::InstStop => inst::cancel(),
            BMsg::Url(u) => {
                if let Err(e) = inst::open(u) {
                    self.bc.inst_err = Some(e);
                }
            }
            BMsg::ShowUpdate => {
                if let Some(d) = self.bc.st.as_ref().and_then(|s| s.install_dir.clone()) {
                    self.bc.cfg.install_dir = d;
                    self.bc_save();
                }
                self.bc.show_update = true;
                return self.bc_info();
            }
            BMsg::Reveal(p) => crate::render_view::reveal(&p),
            BMsg::Poll => return self.bc_poll(),
        }
        Task::none()
    }

    fn bc_poll(&mut self) -> Task<Msg> {
        let evs: Vec<BEv> = QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        let now = Instant::now();
        let mut refresh = false;
        let b = &mut self.bc;
        for e in evs {
            match e {
                BEv::Prog(stage, done, total) => {
                    if let Some(r) = b.run.as_mut() {
                        r.stage = stage;
                        r.done = done;
                        r.total = total;
                        if stage == "render" && r.r0.is_none() {
                            r.r0 = Some(now);
                        }
                        r.eta = match (stage, r.r0) {
                            ("render", Some(t0)) if done > 3 && total > 0 => Some(now.duration_since(t0).as_secs_f64() / done as f64 * total.saturating_sub(done) as f64),
                            _ => None,
                        };
                    }
                }
                BEv::Warn(w) => b.warn = Some(w),
                BEv::Done(res) => {
                    b.run = None;
                    match res {
                        Ok(f) => b.result = Some(f),
                        Err(e) => b.err = Some(e),
                    }
                    refresh = true;
                }
                BEv::Inst(stage, done, total) => b.inst = Some((stage, done, total)),
                BEv::InstDone(res) => {
                    b.inst = None;
                    match res {
                        Ok(uproject) => {
                            b.cfg.project = uproject;
                            b.show_update = false;
                            bodycam::save_cfg(&b.cfg);
                        }
                        Err(e) => b.inst_err = Some(e),
                    }
                    refresh = true;
                }
            }
        }
        if refresh { self.bc_enter() } else { Task::none() }
    }

    fn bc_start(&mut self) -> Task<Msg> {
        let (Some(sel), Some(p), Some(id)) = (self.bc_sel().cloned(), self.demo.parsed.as_ref(), self.demo_player()) else { return Task::none() };
        if self.bc.run.is_some() {
            return Task::none();
        }
        let map = self.bc_map();
        let paths = &self.settings.paths;
        let c = &self.bc.cfg;
        let rain = self.bc.st.as_ref().is_some_and(|s| s.rain_maps.contains(&map));
        // the "Cinematic / after rain" style is always on when installed; tracers, smokes and grenades are always on
        let job: Job = serde_json::from_value(serde_json::json!({
            "demo": p.path, "steamid": id, "start": sel.start, "end": sel.end,
            "engine": c.engine, "project": c.project, "hlae": paths.hlae, "cs2": paths.cs2, "out": paths.out,
            "quality": c.quality, "shake": c.shake, "tracers": true, "smoke": true, "nades": true,
            "style": if rain { "rain" } else { "bodycam" },
        }))
        .unwrap_or_default();
        let b = &mut self.bc;
        b.err = None;
        b.warn = None;
        b.result = None;
        b.run = Some(Run { stage: "export", done: 0, total: frames_of(&sel), r0: None, eta: None });
        if let Ok(mut q) = QUEUE.lock() {
            q.clear();
        }
        std::thread::spawn(move || {
            let res = bodycam::render(job, VER, &|e| match e {
                Ev::Progress(s, d, t) => push(BEv::Prog(s, d, t)),
                Ev::Warning(w) => push(BEv::Warn(w)),
            });
            push(BEv::Done(res));
        });
        Task::none()
    }

    fn bc_install(&mut self) -> Task<Msg> {
        if self.bc.inst.is_some() {
            return Task::none();
        }
        let done: Vec<String> = self.bc.info.as_ref().map(|i| i.done.clone()).unwrap_or_default();
        let first = INSTALL.iter().find(|s| !done.iter().any(|d| d == s.0)).map_or("copy", |s| s.0);
        let job = InstallJob { dir: self.bc.cfg.install_dir.clone(), engine: self.bc.cfg.engine.clone(), cs2: self.settings.paths.cs2.clone() };
        self.bc.inst_err = None;
        self.bc.inst = Some((first, 0, 0));
        std::thread::spawn(move || {
            let res = inst::run(job, VER, &|s, d, t| push(BEv::Inst(s, d, t)));
            push(BEv::InstDone(res));
        });
        Task::none()
    }

    // ---------- view ----------

    pub(crate) fn bodycam_page(&self) -> Element<'_, Msg> {
        let mut page = column![self.rise(self.bc_hero(), self.enter(0.0))].spacing(18).max_width(1260);
        let st = self.bc.st.as_ref();
        if self.bc_need_install() {
            page = page.push(self.rise(self.bc_install_card(), self.enter(0.03)));
        } else if let Some(st) = st.filter(|s| !s.update.is_empty()) {
            page = page.push(self.rise(self.bc_update_bar(st), self.enter(0.03)));
        }
        page = page.extend([
            self.rise(self.bc_reqs_card(), self.enter(0.05)),
            self.rise(self.bc_maps_card(), self.enter(0.07)),
            self.rise(self.bc_moment_card(), self.enter(0.09)),
            self.rise(self.bc_settings_card(), self.enter(0.11)),
            self.rise(self.bc_launch(), self.enter(0.13)),
        ]);
        container(page).padding(Padding { top: 48.0, bottom: 40.0, left: 40.0, right: 40.0 }).center_x(Length::Fill).into()
    }

    fn bc_hero(&self) -> Element<'_, Msg> {
        static POSTER: std::sync::OnceLock<image::Handle> = std::sync::OnceLock::new();
        let poster = POSTER.get_or_init(|| image::Handle::from_bytes(&include_bytes!("../assets/bodycam.jpg")[..]));
        let pic = image(poster.clone()).width(Length::Fill).height(Length::Fill).content_fit(iced::ContentFit::Cover).border_radius(14.0);
        // shade on the left under the text, like .bc-hero__shade
        let shade = container(Space::new()).width(Length::Fill).height(Length::Fill).style(|_| container::Style {
            background: Some(Background::Gradient(Gradient::Linear(
                Linear::new(Radians(PI / 2.0))
                    .add_stop(0.0, Color::from_rgba8(5, 6, 10, 0.95))
                    .add_stop(0.42, Color::from_rgba8(5, 6, 10, 0.8))
                    .add_stop(0.75, Color::from_rgba8(5, 6, 10, 0.15))
                    .add_stop(1.0, Color::from_rgba8(5, 6, 10, 0.0)),
            ))),
            border: Border { radius: 14.0.into(), ..Default::default() },
            ..Default::default()
        });
        let dot = container(Space::new()).width(9).height(9).style(|_| container::Style {
            background: Some(Background::Color(col(0xff3b3b))),
            border: Border { radius: 5.0.into(), ..Default::default() },
            shadow: crate::sh(iced::Shadow { color: col(0xff3b3b), offset: iced::Vector::ZERO, blur_radius: 10.0 }),
            ..Default::default()
        });
        let beta = container(text("BETA").font(MONO_B).size(10).color(col(ACC))).padding([2, 7]).style(|_| container::Style {
            border: Border { color: ca(ACC, 0.7), width: 1.0, radius: 6.0.into() },
            ..Default::default()
        });
        let chips = row(["Unreal Engine 5.8", "Lumen + RT", t!("CS2 hands"), "30 fps · 1080p"].map(|c| {
            container(text(c).font(MONO).size(11).color(col(0xdfe6ee)))
                .padding([3, 9])
                .style(|_| container::Style {
                    background: Some(Background::Color(white(0.05))),
                    border: Border { color: white(0.18), width: 1.0, radius: 7.0.into() },
                    ..Default::default()
                })
                .into()
        }))
        .spacing(6);
        let txt = column![
            row![dot, text("REC · BWC-X1").font(MONO).size(11.5).color(col(0xff6b6b))].spacing(8).align_y(iced::Alignment::Center),
            row![text(t!("Bodycam")).font(HEAD).size(32).color(Color::WHITE), beta].spacing(12).align_y(iced::Alignment::Center),
            text(t!("A demo moment as body-worn camera footage: 120° fisheye, walking shake, in-game hands and weapons, tracers, volumetric smoke and a timestamp in the corner. It renders in Unreal Engine 5 with Lumen lighting: not a CS2 recording but a full rebuild of the scene."))
                .size(14)
                .color(col(0xc9d2dc)),
            chips,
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

    fn bc_btn<'a>(&self, id: u32, label: &'a str, msg: Msg) -> Element<'a, Msg> {
        self.chip_btn(H::Bc(id), label, msg)
    }

    fn bc_update_bar(&self, st: &Status) -> Element<'_, Msg> {
        let names: Vec<&str> = st.update.iter().map(|k| INSTALL.iter().find(|s| s.0 == k).map_or(k.as_str(), |s| clipforge_core::i18n::tr(s.1))).collect();
        let dot = container(Space::new()).width(9).height(9).style(|_| container::Style {
            background: Some(Background::Color(col(ACC))),
            border: Border { radius: 5.0.into(), ..Default::default() },
            ..Default::default()
        });
        let mut r = row![
            dot,
            column![
                text(t!("New features need extra models from CS2")).font(UI_M).size(14).color(Color::WHITE),
                text(names.join(" · ")).font(MONO).size(11).color(col(DIM)),
            ]
            .spacing(3)
            .width(Length::Fill),
            text(t!("rendering works without it")).font(MONO).size(11).color(col(DIM)),
        ]
        .spacing(14)
        .align_y(iced::Alignment::Center);
        if self.bc.run.is_none() {
            r = r.push(self.ghost_btn(H::Bc(HV_UPDATE), t!("Update").into(), Msg::Bc(BMsg::ShowUpdate)));
        }
        container(r)
            .padding([14, 18])
            .style(|_| container::Style {
                background: Some(Background::Color(ca(ACC, 0.05))),
                border: Border { color: ca(ACC, 0.45), width: 1.0, radius: 12.0.into() },
                ..Default::default()
            })
            .into()
    }

    // ---- install ----

    fn bc_install_card(&self) -> Element<'_, Msg> {
        let b = &self.bc;
        let Some(st) = b.st.as_ref() else { return Space::new().into() };
        let info = b.info.as_ref();
        let dir = b.cfg.install_dir.as_str();
        let engine_ok = st.engine.is_some();
        let done: Vec<&str> = info.map(|i| i.done.iter().map(String::as_str).collect()).unwrap_or_default();
        let outdated: Vec<&str> = info.map(|i| i.outdated.iter().map(String::as_str).collect()).unwrap_or_default();
        let drive = info.and_then(|i| i.drives.iter().find(|d| dir.to_uppercase().starts_with(&d.root.to_uppercase())));
        let low_disk = drive.is_some_and(|d| d.free_gb < MIN_FREE_GB) && done.is_empty();
        let cs2_ok = info.is_some_and(|i| i.cs2_ok);
        let busy = b.inst.is_some() || info.is_some_and(|i| i.running);
        let can = engine_ok && cs2_ok && !dir.is_empty() && !low_disk && !busy;
        let updating = !outdated.is_empty();
        let partial = !updating && !done.is_empty() && done.len() < INSTALL.len();
        let finished = INSTALL.iter().filter(|s| done.contains(&s.0)).count();

        // step 1: engine
        let mut s1 = column![text(format!("Unreal Engine {}", st.need_ver)).font(UI_M).size(15).color(Color::WHITE)].spacing(8);
        if let Some(e) = &st.engine {
            s1 = s1.push(text(format!("{e}{}", st.engine_ver.as_ref().map_or(String::new(), |v| format!(" · {v}")))).font(MONO).size(11.5).color(col(DIM)));
        } else {
            s1 = s1.push(text(t!("The engine is free but can't be bundled, so install it yourself: 5 minutes of clicking and ~60 GB of disk.")).size(13).color(col(0xc9d2dc)));
            let steps = [
                t!("Install and open the Epic Games Launcher, sign in to your Epic account.").to_string(),
                t!("On the left pick Unreal Engine, then the \"Library\" tab at the top.").into(),
                t!("Next to \"Engine Versions\" press \"+\", pick version {v} and \"Install\".", v = st.need_ver),
                t!("When it's done, come back and press \"Check again\".").into(),
            ];
            s1 = s1.push(column(steps.into_iter().enumerate().map(|(i, s)| {
                row![text(format!("{}.", i + 1)).font(MONO).size(12).color(col(ACC)).width(18), text(s).size(13).color(col(TEXT))].into()
            }))
            .spacing(4));
            s1 = s1.push(
                row![
                    self.ghost_btn(H::Bc(HV_EPIC), t!("Open Epic Launcher").into(), Msg::Bc(BMsg::Url(EPIC_UE))),
                    self.bc_btn(HV_EPIC_DL, t!("Get the launcher"), Msg::Bc(BMsg::Url(EPIC_DOWNLOAD))),
                    self.bc_btn(HV_CHECK, if b.checking { t!("checking...") } else { t!("Check again") }, Msg::Bc(BMsg::Check)),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            );
        }

        // step 2: drive
        let mut drives = row![].spacing(8);
        for (i, d) in info.map(|i| i.drives.as_slice()).unwrap_or_default().iter().enumerate() {
            let on = drive.is_some_and(|x| x.root == d.root);
            let small = d.free_gb < MIN_FREE_GB;
            let id = H::Bc(HV_DRIVE + i as u32);
            let h = if on { 0.0 } else { self.hv(id) };
            let sl = self.sel(id, on);
            let fg = if on { col(ACC) } else if small { fade(col(DIM), 0.6) } else { mix(col(TEXT), Color::WHITE, h) };
            let tile = container(
                column![
                    text(d.root.trim_end_matches('\\').to_string()).font(MONO_B).size(15).color(fg),
                    text(t!("{gb} GB free", gb = format!("{:.0}", d.free_gb))).font(MONO).size(11).color(if small { col(RED) } else { col(DIM) }),
                ]
                .spacing(3),
            )
            .padding([9, 14])
            .style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(ACC, 0.1), sl))),
                border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 10.0.into() },
                ..Default::default()
            });
            let locked = busy || partial || updating;
            let m = mouse_area(tile).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false));
            drives = drives.push(if locked { Element::from(m) } else { m.on_press(Msg::Bc(BMsg::Drive(d.root.clone()))).interaction(mouse::Interaction::Pointer).into() });
        }
        let mut s2 = column![
            text(t!("Where to install")).font(UI_M).size(15).color(Color::WHITE),
            text(t!("Needs ~25 GB. A fast SSD is best: Unreal reads the project all the time while rendering.")).size(13).color(col(0xc9d2dc)),
            drives,
        ]
        .spacing(8);
        if !dir.is_empty() {
            s2 = s2.push(text(format!("{dir}\\CS2Cine")).font(MONO).size(11.5).color(col(DIM)));
        }
        if low_disk {
            s2 = s2.push(text(t!("Less than {gb} GB on this drive, pick another one", gb = format!("{MIN_FREE_GB:.0}"))).font(MONO).size(11.5).color(col(RED)));
        }
        if partial && !busy {
            s2 = s2.push(text(t!("Setup was started here, it will pick up where it stopped")).font(MONO).size(11.5).color(col(DIM)));
        }

        // step 3: stages
        let mut s3 = column![text(t!("Build from CS2")).font(UI_M).size(15).color(Color::WHITE)].spacing(8);
        if info.is_some() && !cs2_ok {
            s3 = s3.push(text(t!("CS2 not found, set the cs2.exe path in Settings")).font(MONO).size(11.5).color(col(RED)));
        }
        let first_todo = INSTALL.iter().find(|s| !done.contains(&s.0)).map(|s| s.0);
        let mut list = column![].spacing(4);
        for (k, name, hint) in INSTALL {
            let is_done = done.contains(&k);
            let cur = b.inst.filter(|r| r.0 == k && !is_done);
            let (c, mark) = if is_done {
                (col(TEAL), "✓")
            } else if cur.is_some() {
                (col(ACC), "●")
            } else if outdated.contains(&k) && b.inst_err.is_none() {
                (col(WARN), "↻")
            } else if b.inst_err.is_some() && !busy && first_todo == Some(k) {
                (col(RED), "✕")
            } else {
                (fade(col(DIM), 0.6), "○")
            };
            let note = match cur {
                Some((_, d, t)) if t > 0 => format!("{d} / {t}"),
                _ if is_done => t!("done").into(),
                _ if outdated.contains(&k) => t!("new version available").into(),
                _ => clipforge_core::i18n::tr(hint).to_string(),
            };
            let mut line = column![
                row![
                    text(mark).font(MONO_B).size(12).color(c).width(16),
                    text(clipforge_core::i18n::tr(name)).size(13.5).color(if is_done || cur.is_some() { Color::WHITE } else { col(TEXT) }).width(Length::FillPortion(5)),
                    text(note).font(MONO).size(11).color(col(DIM)).width(Length::FillPortion(6)),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center)
            ]
            .spacing(5);
            if let Some((_, d, t)) = cur {
                line = line.push(container(bar(if t > 0 { d as f32 / t as f32 } else { 0.08 }, 3.0)).padding(Padding { left: 26.0, ..Padding::ZERO }));
            }
            list = list.push(container(line).padding([7, 10]).style(move |_| container::Style {
                background: Some(Background::Color(if cur.is_some() { ca(ACC, 0.06) } else { white(0.015) })),
                border: Border { color: if cur.is_some() { ca(ACC, 0.4) } else { col(LINE) }, width: 1.0, radius: 9.0.into() },
                ..Default::default()
            }));
        }
        s3 = s3.push(list);

        let step = |n: &str, ok: bool, off: bool, body: Element<'static, Msg>| -> Element<'static, Msg> {
            let c = if ok { col(TEAL) } else if off { fade(col(DIM), 0.5) } else { col(ACC) };
            let badge = container(text(n.to_string()).font(MONO_B).size(13).color(c)).center_x(30).center_y(30).style(move |_| container::Style {
                background: Some(Background::Color(fade(c, 0.1))),
                border: Border { color: fade(c, 0.6), width: 1.0, radius: 15.0.into() },
                ..Default::default()
            });
            let body = container(body).width(Length::Fill);
            let r = row![badge, body].spacing(14);
            container(r).style(move |_| container::Style { text_color: None, ..Default::default() }).padding(Padding { bottom: 6.0, ..Padding::ZERO }).into()
        };
        let pct = {
            let cur = b.inst.and_then(|(k, d, t)| (INSTALL.iter().any(|s| s.0 == k) && !done.contains(&k) && t > 0).then(|| d as f64 / t as f64)).unwrap_or(0.0);
            if b.inst.is_some_and(|r| r.0 == "done") { 100.0 } else { (finished as f64 + cur) / INSTALL.len() as f64 * 100.0 }
        };
        let mut foot = row![
            column![
                bar(pct as f32 / 100.0, 6.0),
                row![
                    text(format!("{pct:.0}%")).font(MONO_B).size(12).color(col(ACC)),
                    text(t!("you can close the app, it resumes from the same step")).font(MONO).size(11).color(col(DIM)),
                ]
                .spacing(10)
            ]
            .spacing(6)
            .width(Length::Fill)
        ]
        .spacing(18)
        .align_y(iced::Alignment::Center);
        foot = foot.push(if busy {
            self.ghost_btn(H::Bc(HV_STOP), t!("Stop").into(), Msg::Bc(BMsg::InstStop))
        } else {
            let label = if updating { t!("Update") } else if partial { t!("Continue setup") } else { t!("Install bodycam") };
            self.go_btn(H::Bc(HV_INSTALL), label.into(), can, Msg::Bc(BMsg::InstStart))
        });
        let mut body = column![
            step(if engine_ok { "✓" } else { "1" }, engine_ok, false, s1.into()),
            step("2", false, !engine_ok, s2.into()),
            step("3", false, !engine_ok, s3.into()),
            foot,
        ]
        .spacing(14);
        if let Some(e) = &b.inst_err {
            body = body.push(text(e.clone()).font(MONO).size(12).color(col(RED)));
        }
        let meta = if busy {
            t!("installing...").to_string()
        } else if updating {
            t!("update: {n}", n = outdated.len())
        } else if partial {
            t!("{finished} of {n} done", finished, n = INSTALL.len())
        } else {
            t!("~30 min · ~25 GB").into()
        };
        self.card(t!("Bodycam setup"), meta, body, Length::Fill)
    }

    // ---- requirements ----

    fn bc_req<'a>(&self, lv: Lv, title: String, detail: String, fix: String, extra: Option<Element<'a, Msg>>) -> Element<'a, Msg> {
        let c = lv.color();
        let dot = container(Space::new()).width(10).height(10).style(move |_| container::Style {
            background: Some(Background::Color(c)),
            border: Border { radius: 5.0.into(), ..Default::default() },
            shadow: crate::sh(iced::Shadow { color: c, offset: iced::Vector::ZERO, blur_radius: 8.0 }),
            ..Default::default()
        });
        let mut body = column![text(title).font(UI_M).size(14.5).color(Color::WHITE)].spacing(3).width(Length::Fill);
        if !detail.is_empty() {
            body = body.push(text(detail).font(MONO).size(11).color(col(DIM)));
        }
        if lv != Lv::Ok && !fix.is_empty() {
            body = body.push(text(fix).size(12.5).color(col(0xc9d2dc)));
        }
        if let Some(e) = extra {
            body = body.push(container(e).padding(Padding { top: 4.0, ..Padding::ZERO }));
        }
        let r = row![container(dot).padding(Padding { top: 5.0, ..Padding::ZERO }), body, text(lv.tag()).font(MONO).size(10).color(c)].spacing(12);
        // the state color is in the border (a full-height stripe would stretch the card over the whole scroll)
        container(r)
            .padding([12, 14])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02), fade(c, 0.05), 1.0))),
                border: Border { color: mix(col(LINE_HI), fade(c, 0.55), 0.6), width: 1.0, radius: 10.0.into() },
                ..Default::default()
            })
            .into()
    }

    fn bc_reqs_card(&self) -> Element<'_, Msg> {
        let (Some(st), Some(r)) = (self.bc.st.as_ref(), self.bc_reqs()) else {
            return self.card(t!("What it needs"), t!("checking...").into(), text(t!("looking at what's installed...")).font(MONO).size(12).color(col(DIM)), Length::Fill);
        };
        let c = &self.bc.cfg;
        let gb = |v: Option<f64>| v.map_or(String::new(), |v| t!(" · {v} GB", v));
        let mut eng_btns = row![self.bc_btn(HV_ENGINE, t!("Choose folder"), Msg::Bc(BMsg::Browse(0)))].spacing(6);
        if !c.engine.is_empty() {
            eng_btns = eng_btns.push(self.bc_btn(HV_ENGINE_AUTO, t!("Find automatically"), Msg::Bc(BMsg::Auto(0))));
        }
        let mut proj_btns = row![self.bc_btn(HV_PROJECT, t!("Choose .uproject"), Msg::Bc(BMsg::Browse(1)))].spacing(6);
        if !c.project.is_empty() {
            proj_btns = proj_btns.push(self.bc_btn(HV_PROJECT_AUTO, t!("Find automatically"), Msg::Bc(BMsg::Auto(1))));
        }
        let sel = self.bc_sel().is_some();
        let items = vec![
            self.bc_req(
                r.engine,
                format!("Unreal Engine {}", st.need_ver),
                st.engine.as_ref().map_or(t!("not found").into(), |e| format!("{e}{}", st.engine_ver.as_ref().map_or(String::new(), |v| format!(" · {v}")))),
                if st.engine.is_some() {
                    t!("The project is made for {v}: on another version its assets may not open", v = st.need_ver)
                } else {
                    t!("Install it from Epic Games Launcher → Unreal Engine → Library → + version {v}. ~60 GB", v = st.need_ver)
                },
                Some(eng_btns.into()),
            ),
            self.bc_req(
                r.project,
                t!("CS2Cine project").into(),
                st.project.clone().unwrap_or_else(|| t!("not found").into()),
                if st.project.is_some() { t!("The project lacks Scripts/scene.py, look_bodycam.env or comp_bodycam.txt").into() } else { t!("The folder with CS2Cine.uproject: map, lighting, materials and the scene script").into() },
                Some(proj_btns.into()),
            ),
            self.bc_req(
                r.hands,
                t!("CS2 hands: every gun and the knife").into(),
                if st.vm { t!("in-game viewmodel with animations").into() } else { t!("no Content/VM_vm_ak47").into() },
                t!("First-person CS2 hand, glove and weapon models are part of the CS2Cine project").into(),
                None,
            ),
            self.bc_req(
                r.agents,
                t!("Enemy models").into(),
                if st.agents { t!("agent_t with run, walk and death animations").into() } else { t!("no agent_t animations").into() },
                t!("It renders without them, but there will be no enemies in the shot").into(),
                None,
            ),
            self.bc_req(
                r.gpu,
                t!("GPU").into(),
                st.gpu.as_ref().map_or(t!("not detected").into(), |g| format!("{g}{}", gb(st.vram_gb))),
                if r.gpu == Lv::Bad {
                    t!("Under 8 GB of VRAM: Unreal with Lumen and volumetric smoke will most likely fail to start or crash mid-render").into()
                } else {
                    t!("Final takes ~12 GB of VRAM (measured on a 12 GB card: almost all of it). On this card, draft only").into()
                },
                None,
            ),
            self.bc_req(
                r.ram,
                t!("System memory").into(),
                st.ram_gb.map_or(t!("not detected").into(), |v| t!("{g} GB", g = v.round())),
                if r.ram == Lv::Bad {
                    t!("Unreal takes ~9.5 GB while rendering: {g} GB isn't enough together with Windows", g = st.ram_gb.unwrap_or(0.0).round())
                } else {
                    t!("Unreal takes ~9.5 GB while rendering: on 16 GB close the browser, the game and anything heavy").into()
                },
                None,
            ),
            self.bc_req(
                r.disk,
                t!("Disk space").into(),
                st.free_gb.map_or(String::new(), |v| {
                    t!("{v} GB free{need}", v, need = if sel { t!(" · this moment needs ~{gb} GB", gb = format!("{:.1}", self.bc_need_gb())) } else { String::new() })
                }),
                t!("Frames are written as PNG and deleted once the video is built, but the space is needed while rendering").into(),
                None,
            ),
            self.bc_req(
                r.ffmpeg,
                "ffmpeg".into(),
                if st.ffmpeg { t!("to build the video").into() } else { t!("not found").into() },
                t!("Install HLAE in Settings: ffmpeg comes with it").into(),
                None,
            ),
            self.bc_req(
                r.editor,
                t!("Unreal editor closed").into(),
                if st.editor_open { t!("the editor is open now").into() } else { t!("ok").into() },
                t!("Close the editor before rendering: the scene is rebuilt and saves the map level").into(),
                None,
            ),
        ];
        let all_ok = r.all().iter().all(|l| *l == Lv::Ok);
        let meta = if all_ok { t!("all set") } else if r.blocking() { t!("something is missing") } else { t!("ready to render") };
        let body = column![
            crate::demo_view::grid(items, 2),
            row![space::horizontal(), self.bc_btn(HV_CHECK, if self.bc.checking { t!("checking...") } else { t!("Check again") }, Msg::Bc(BMsg::Check))],
        ]
        .spacing(10);
        self.card(t!("What it needs"), meta.into(), body, Length::Fill)
    }

    // ---- maps ----

    fn bc_maps_card(&self) -> Element<'_, Msg> {
        let cur = self.bc_map();
        let st = self.bc.st.as_ref();
        let tiles: Vec<Element<Msg>> = POOL
            .iter()
            .map(|m| {
                let sup = SUPPORTED.contains(m);
                let ready = sup && st.is_none_or(|s| s.maps.iter().any(|x| x == m));
                let here = cur == *m;
                let label = if ready { t!("READY") } else if sup { t!("NO LEVEL") } else { t!("SOON") };
                let tile = container(
                    column![
                        text(home::map_name(m)).font(UI_M).size(13.5).color(if ready { Color::WHITE } else { fade(col(DIM), 0.7) }),
                        text(label).font(MONO).size(10).color(if ready { col(TEAL) } else { fade(col(DIM), 0.6) }),
                    ]
                    .spacing(3),
                )
                .padding([10, 12])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(if ready { ca(TEAL, 0.06) } else { white(0.01) })),
                    border: Border {
                        color: if here { col(ACC) } else if ready { fade(col(TEAL), 0.7) } else { col(LINE) },
                        width: if here { 1.5 } else { 1.0 },
                        radius: 10.0.into(),
                    },
                    ..Default::default()
                });
                tile.into()
            })
            .collect();
        self.card(t!("Maps"), t!("{a} of {b}", a = SUPPORTED.len(), b = POOL.len()), crate::equal::equal(tiles, 6.0), Length::Fill)
    }

    // ---- moment ----

    fn bc_archive_btns(&self, n: usize) -> Vec<Element<'_, Msg>> {
        self.arc
            .list
            .iter()
            .filter(|d| SUPPORTED.contains(&d.map()))
            .take(n)
            .enumerate()
            .map(|(i, d)| self.chip_btn(H::Bc(HV_ARCH + i as u32), crate::studio::leak(d.name().to_string()), Msg::Demo(crate::demo_view::DMsg::Open(d.path.clone()))))
            .collect()
    }

    fn bc_moment_card(&self) -> Element<'_, Msg> {
        let d = &self.demo;
        let map = self.bc_map();
        let map_ok = SUPPORTED.contains(&map.as_str());
        let st = self.bc.st.as_ref();
        let map_missing = map_ok && st.is_some_and(|s| s.project.is_some() && !s.maps.contains(&map));
        let clips = self.bc_clips();
        let players = d.parsed.as_ref().map(|p| p.players.as_slice()).unwrap_or_default();
        let me = self.demo_player().and_then(|id| players.iter().find(|p| p.id == id));
        let open = d.parsed.is_some() || d.opening.is_some();
        let mut body = column![].spacing(12);
        let pick_file = Msg::Demo(crate::demo_view::DMsg::Pick);

        // open demo
        if let Some(path) = d.opening.as_ref().or(d.parsed.as_ref().map(|p| &p.path)) {
            let sub = if d.opening.is_some() && d.unpacking {
                t!("unpacking...").to_string()
            } else if d.opening.is_some() {
                t!("opening...").to_string()
            } else {
                format!("{} · {} · {}", if map.is_empty() { "...".into() } else { home::map_name(&map) }, clipforge_core::i18n::plural(players.len() as u64, "{n} player", "{n} players"), clipforge_core::i18n::plural(clips.len() as u64, "{n} moment", "{n} moments"))
            };
            let title = self.arc.list.iter().find(|a| a.path.eq_ignore_ascii_case(path)).map_or_else(|| file_name(path).to_string(), |a| a.name().to_string());
            let r = row![
                column![text(title).font(MONO_B).size(14).color(Color::WHITE), text(sub).font(MONO).size(11.5).color(col(DIM))].spacing(4).width(Length::Fill),
                self.bc_btn(HV_DEMO, t!("Change demo"), pick_file.clone()),
            ]
            .spacing(12)
            .align_y(iced::Alignment::Center);
            body = body.push(container(r).padding([10, 14]).style(|_| container::Style {
                background: Some(Background::Color(white(0.02))),
                border: Border { color: col(LINE_HI), width: 1.0, radius: 10.0.into() },
                ..Default::default()
            }));
        }

        if let Some(e) = &d.error {
            body = body.push(text(e.clone()).font(MONO).size(12).color(col(RED)));
        }

        if !open {
            let mut btns = vec![self.ghost_btn(H::Bc(HV_DEMO), t!("Choose .dem").into(), pick_file)];
            btns.extend(self.bc_archive_btns(6));
            body = body.push(empty(t!("Open a Dust2 or Mirage demo and its moments show up here.").into(), btns));
        } else if d.opening.is_some() || map.is_empty() {
            body = body.push(text(t!("reading the demo...")).font(MONO).size(12).color(col(DIM)));
        } else if !map_ok {
            let mut btns = vec![self.ghost_btn(H::Bc(HV_DEMO + 50), t!("Another demo").into(), pick_file)];
            btns.extend(self.bc_archive_btns(4));
            body = body.push(empty(t!("{map} isn't supported yet: only Dust2 and Mirage are ready in Unreal. Open a demo on one of them.", map = home::map_name(&map)), btns));
        } else if map_missing && !self.bc_need_install() {
            let mut btns = vec![];
            if st.is_some_and(|s| !s.update.is_empty()) {
                btns.push(self.go_btn(H::Bc(HV_MAPFIX), t!("Get the map").into(), true, Msg::Bc(BMsg::ShowUpdate)));
            }
            btns.push(self.ghost_btn(H::Bc(HV_DEMO + 50), t!("Another demo").into(), pick_file));
            body = body.push(empty(t!("The {map} level isn't built in your Unreal project yet. It has to be pulled from CS2: ~2 GB, ~15 min.", map = home::map_name(&map)), btns));
        } else {
            // players
            let btns = self.player_tiles(|i| H::Bc(HV_PLAYER + i));
            if !btns.is_empty() {
                body = body.push(crate::demo_view::grid(btns, 5));
            }
            if clips.is_empty() {
                body = body.push(text(t!("This player has no moments, pick another one.")).size(13.5).color(col(DIM)));
            } else {
                let sel = self.bc_sel().map(|c| c.round);
                let cards: Vec<Element<Msg>> = clips.iter().map(|c| self.bc_moment(c, sel == Some(c.round))).collect();
                body = body.push(crate::demo_view::grid(cards, 4));
            }
            body = body.push(text(t!("The hands hold the same weapon as in the demo: every CS2 gun, the knife, grenades and C4. Dual Berettas show as a Deagle for now.")).font(MONO).size(11).color(col(DIM)));
        }
        let meta = if open { format!("{} · {}", if map.is_empty() { "...".into() } else { home::map_name(&map) }, me.map_or("", |m| m.name.as_str())) } else { t!("no demo open").into() };
        self.card(t!("Moment"), meta, body, Length::Fill)
    }

    /// The players of the open demo as buttons; the chosen one is shared by every tab
    pub(crate) fn player_tiles(&self, id: impl Fn(u32) -> H) -> Vec<Element<'_, Msg>> {
        let players = self.demo.parsed.as_ref().map(|p| p.players.as_slice()).unwrap_or_default();
        let me = self.demo_player();
        let mut btns: Vec<Element<Msg>> = Vec::new();
        for (i, pl) in players.iter().enumerate() {
            let on = me.as_deref() == Some(pl.id.as_str());
            let hid = id(i as u32);
            let h = if on { 0.0 } else { self.hv(hid) };
            let sl = self.sel(hid, on);
            let b = container(
                column![
                    text(pl.name.clone()).font(UI_M).size(13.5).color(mix(mix(col(TEXT), Color::WHITE, h), Color::WHITE, sl)).wrapping(text::Wrapping::None),
                    text(format!("{} K", pl.kills)).font(MONO).size(10.5).color(col(DIM)),
                ]
                .spacing(3),
            )
            .padding([8, 12])
            .width(Length::Fill)
            .clip(true)
            .style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(ACC, 0.1), sl))),
                border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 12.0.into() },
                ..Default::default()
            });
            btns.push(hoverable(b, hid, Msg::Demo(crate::demo_view::DMsg::Player(pl.id.clone()))));
        }
        btns
    }

    fn bc_moment<'a>(&self, c: &Clip, on: bool) -> Element<'a, Msg> {
        let sec = (c.end - c.start) as f64 / 64.0;
        let sub = t!("{sec} s · {n} frames", sec = format!("{sec:.1}"), n = (sec * 30.0).round());
        self.moment_tile(c, on, H::Bc(HV_MO + c.round), H::Bc(HV_MO + 1000 + c.round), sub, Msg::Bc(BMsg::Pick(c.round)))
    }

    /// A moment as a selectable card; `id3d` is the 3D preview button on it
    pub(crate) fn moment_tile<'a>(&self, c: &Clip, on: bool, id: H, id3d: H, sub: String, msg: Msg) -> Element<'a, Msg> {
        let h = if on { 0.0 } else { self.hv(id) };
        let sl = self.sel(id, on);
        let k = match c.kind.as_str() {
            "ace" => col(0xff4d6d),
            "clutch" => col(0xb48cff),
            "multi" => col(WARN),
            _ => col(TEAL),
        };
        let tag = |s: String| -> Element<'a, Msg> {
            container(text(s).font(MONO).size(10).color(k))
                .padding([2, 6])
                .style(move |_| container::Style { border: Border { color: fade(k, 0.45), width: 1.0, radius: 5.0.into() }, ..Default::default() })
                .into()
        };
        let radio = container(if on { Element::from(container(Space::new()).width(7).height(7).style(|_| container::Style { background: Some(Background::Color(col(ACC))), border: Border { radius: 4.0.into(), ..Default::default() }, ..Default::default() })) } else { Space::new().into() })
            .center_x(15)
            .center_y(15)
            .style(move |_| container::Style { border: Border { color: mix(col(LINE_HI), col(ACC), sl), width: 2.0, radius: 8.0.into() }, ..Default::default() });
        let mut top = row![
            container(text(format!("R{:02}", c.round)).font(MONO).size(10.5).color(col(DIM))).padding([2, 6]).style(|_| container::Style {
                border: Border { color: col(LINE_HI), width: 1.0, radius: 5.0.into() },
                ..Default::default()
            }),
            text(if c.kills >= 5 { "ACE".to_string() } else { format!("{}K", c.kills) }).font(HEAD).size(16).color(Color::WHITE),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);
        if c.clutch > 0 {
            top = top.push(tag(format!("1v{}", c.clutch)));
        }
        if c.hs > 0 {
            top = top.push(tag(format!("{} HS", c.hs)));
        }
        top = top.push(space::horizontal()).push(self.moment_3d(c, id3d)).push(radio);
        let stripe = container(Space::new()).width(3).height(56).style(move |_| container::Style {
            background: Some(Background::Color(mix(fade(k, 0.55 + 0.45 * h), col(ACC), sl))),
            ..Default::default()
        });
        let inner = column![top, text(sub).font(MONO).size(10.5).color(col(DIM))].spacing(6);
        let card = container(row![stripe, container(inner).padding([11, 12]).width(Length::Fill)].align_y(iced::Alignment::Center))
            .width(Length::Fill)
            .clip(true)
            .style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02 + 0.02 * h), ca(ACC, 0.07), sl))),
                border: Border { color: mix(mix(col(LINE_HI), white(0.22), h), ca(ACC, 0.8), sl), width: 1.0, radius: 10.0.into() },
                ..Default::default()
            });
        hoverable(crate::shift::shift(card, iced::Vector::new(0.0, -h)), id, msg)
    }

    // ---- settings ----

    fn bc_settings_card(&self) -> Element<'_, Msg> {
        let c = &self.bc.cfg;
        let seg: Vec<Element<Msg>> = [("draft", t!("Draft"), t!("1080p · fast")), ("final", t!("Final"), t!("3K → 1080p · sharp"))]
            .into_iter()
            .enumerate()
            .map(|(i, (k, n, d))| {
                let on = c.quality == k;
                let id = H::Bc(HV_Q + i as u32);
                let h = if on { 0.0 } else { self.hv(id) };
                let sl = self.sel(id, on);
                let b = container(column![text(n).font(UI_M).size(14).color(mix(mix(col(TEXT), Color::WHITE, h), Color::WHITE, sl)), text(d).font(MONO).size(10.5).color(mix(col(DIM), col(ACC), sl))].spacing(3))
                    .padding([9, 16])
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(ACC, 0.1), sl))),
                        border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 10.0.into() },
                        ..Default::default()
                    });
                hoverable(b, id, Msg::Bc(BMsg::Quality(k)))
            })
            .collect();
        let mut body = column![row![text(t!("Quality")).size(14).color(col(TEXT)).width(160), container(crate::equal::equal(seg, 8.0)).max_width(460)].align_y(iced::Alignment::Center)].spacing(16);
        if let Some(v) = self.bc.st.as_ref().and_then(|s| s.vram_gb).filter(|v| *v < VRAM_FINAL_GB && c.quality == "final") {
            body = body.push(
                row![
                    text(t!("The GPU has {v} GB and final needs ~12 GB: the render may crash or take several times longer.", v)).font(MONO).size(12).color(col(WARN)).width(Length::Fill),
                    self.bc_btn(HV_DRAFT, t!("Draft"), Msg::Bc(BMsg::Quality("draft"))),
                ]
                .spacing(12)
                .align_y(iced::Alignment::Center),
            );
        }
        let s = slider(0.0..=2.0, c.shake, |v| Msg::Bc(BMsg::Shake(v))).step(0.1).height(20).style(crate::studio::slider_style);
        body = body.push(
            column![
                row![text(t!("Camera shake")).size(14).color(col(TEXT)), space::horizontal(), text(format!("{:.1}", c.shake)).font(MONO_B).size(13).color(col(ACC))],
                s,
                text(t!("Steps, turns and recoil: 1 is a real body camera, 0 keeps the camera still on the chest")).size(12).color(col(DIM)),
            ]
            .spacing(6),
        );
        self.card(t!("Camera and effects"), if c.quality == "draft" { t!("draft").into() } else { t!("final").into() }, body, Length::Fill)
    }

    // ---- start ----

    fn bc_launch(&self) -> Element<'_, Msg> {
        let b = &self.bc;
        let sel = self.bc_sel();
        let frames = sel.map_or(0, frames_of);
        let est = frames as f64 * if b.cfg.quality == "draft" { SEC_DRAFT } else { SEC_FINAL } + OVERHEAD_S;
        let pct = match &b.run {
            Some(r) => {
                let part = if r.total > 0 { (r.done as f64 / r.total as f64).min(1.0) } else { 0.0 };
                match r.stage {
                    "export" => 2.0,
                    "scene" => 6.0,
                    "warmup" => 10.0,
                    "render" => 10.0 + 80.0 * part,
                    "fix" => 90.0 + 3.0 * part,
                    "sound" => 93.0,
                    "encode" => 93.0 + 7.0 * part,
                    _ => 100.0,
                }
            }
            None if b.result.is_some() => 100.0,
            None => 0.0,
        };
        let state = match &b.run {
            Some(r) => stage_name(r.stage).to_string(),
            None if b.result.is_some() => t!("done").into(),
            None => t!("waiting").into(),
        };
        let mut info = row![text(sel.map_or(t!("no moment picked").to_string(), |c| t!("R{r} · {frames} frames", r = c.round, frames))).font(MONO).size(13).color(col(TEXT))].spacing(16);
        if sel.is_some() {
            info = info.push(text(format!("≈ {}", fmt_dur(est))).font(MONO).size(13).color(col(DIM)));
        }
        info = info.push(space::horizontal()).push(text(state).font(MONO_B).size(13).color(col(ACC)));
        let mut legend = format!("{pct:.0}%");
        if let Some(r) = b.run.as_ref() {
            if r.stage == "render" && r.total > 0 {
                legend += &format!(" · {} / {}", r.done, r.total);
            }
            if let Some(e) = r.eta {
                legend += &t!(" · ~{t} left", t = fmt_dur(e));
            }
        }
        let map_ok = SUPPORTED.contains(&self.bc_map().as_str());
        let blocking = self.bc_reqs().is_none_or(|r| r.blocking());
        let editor = b.st.as_ref().is_some_and(|s| s.editor_open);
        let can = sel.is_some() && map_ok && !blocking && !editor;
        let mut btns = row![].spacing(8).align_y(iced::Alignment::Center);
        if b.run.is_some() {
            btns = btns.push(self.ghost_btn(H::Bc(HV_STOP), t!("Stop").into(), Msg::Bc(BMsg::Stop)));
        } else {
            if let Some(f) = &b.result {
                btns = btns.push(self.ghost_btn(H::Bc(HV_SHOW), t!("Show file").into(), Msg::Bc(BMsg::Reveal(f.clone()))));
                btns = btns.push(self.ghost_btn(H::Bc(HV_GALLERY), t!("To highlights").into(), Msg::Tab(crate::tab::HIGHLIGHTS)));
            }
            btns = btns.push(self.go_btn(H::Bc(HV_GO), t!("Render in Unreal").into(), can, Msg::Bc(BMsg::Start)));
        }
        let mut body = column![
            info,
            bar(pct as f32 / 100.0, 6.0),
            row![text(legend).font(MONO).size(11.5).color(col(DIM)), space::horizontal(), btns].align_y(iced::Alignment::Center),
        ]
        .spacing(12);
        if editor && b.run.is_none() {
            body = body.push(text(t!("Close the Unreal Engine editor to start the render")).font(MONO).size(12).color(col(WARN)));
        }
        if let Some(w) = &b.warn {
            body = body.push(text(w.clone()).font(MONO).size(12).color(col(WARN)));
        }
        if let Some(e) = &b.err {
            body = body.push(text(e.clone()).font(MONO).size(12).color(col(RED)));
        }
        container(body).padding([20, 22]).width(Length::Fill).style(|_| crate::card_style(1.0, 0.0)).into()
    }
}

pub(crate) fn empty<'a>(msg: String, btns: Vec<Element<'a, Msg>>) -> Element<'a, Msg> {
    column![text(msg).size(14).color(col(0xc9d2dc)), row(btns).spacing(8).align_y(iced::Alignment::Center)].spacing(10).into()
}

pub(crate) fn hoverable<'a>(e: impl Into<Element<'a, Msg>>, id: H, msg: Msg) -> Element<'a, Msg> {
    mouse_area(e).on_press(msg).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into()
}

pub(crate) fn bar<'a>(p: f32, h: f32) -> Element<'a, Msg> {
    let p = p.clamp(0.0, 1.0);
    let track = move |_: &iced::Theme| container::Style {
        background: Some(Background::Color(col(LINE))),
        border: Border { radius: (h / 2.0).into(), ..Default::default() },
        ..Default::default()
    };
    // an empty bar, without the fill dot at the start
    if p <= 0.0 {
        return container(Space::new()).width(Length::Fill).height(h).style(track).into();
    }
    container(row![
        container(space::horizontal()).width(Length::FillPortion((p * 1000.0) as u16 + 1)).height(h).style(move |_| container::Style {
            background: Some(crate::grad(1.0)),
            border: Border { radius: (h / 2.0).into(), ..Default::default() },
            ..Default::default()
        }),
        space::horizontal().width(Length::FillPortion(((1.0 - p) * 1000.0) as u16 + 1)),
    ])
    .height(h)
    .style(move |_| container::Style {
        background: Some(Background::Color(col(LINE))),
        border: Border { radius: (h / 2.0).into(), ..Default::default() },
        ..Default::default()
    })
    .into()
}
