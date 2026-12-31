// First-run setup wizard: finds CS2, gets HLAE and ffmpeg, picks the highlights folder and the
// recording key, then records a 5-second test clip. Everything it sets lives in Settings too.
use crate::anim::{self, OUT};
use crate::settings_view::SMsg;
use crate::{App, H, Msg, blocking, ca, col, fade, mix, sh, white};
use crate::{ACC, DIM, LINE, LINE_HI, MONO, MONO_B, PANEL, RED, TEAL, TEXT, UI_B, UI_M, WARN};
use clipforge_core::job::Input;
use clipforge_core::rec::host::{Ev, Sink};
use clipforge_core::settings::START_KEYS;
use clipforge_core::setup::Scan;
use iced::widget::canvas::{self, Geometry, Path, Stroke, path::Arc};
use iced::widget::{Space, canvas as cv, column, container, mouse_area, row, space, text};
use iced::{Background, Border, Color, Element, Length, Padding, Point, Radians, Rectangle, Renderer, Shadow, Task, Theme, Vector, mouse};
use std::sync::{Arc as Shared, Mutex};
use std::time::{Duration, Instant};

const STEPS: [&str; 6] = ["Hello", "Game", "Recording", "Folder", "Key", "Test"];
const LAST: usize = STEPS.len() - 1;

// hover ids
const HV_STEP: u32 = 0; // +i
const HV_NEXT: u32 = 10;
const HV_BACK: u32 = 11;
const HV_SKIP: u32 = 12;
const HV_CLOSE: u32 = 13;
const HV_LANG: u32 = 20; // +i
const HV_PICK: u32 = 30; // +k
const HV_SCAN: u32 = 34;
const HV_RETRY: u32 = 35;
const HV_FOLDER: u32 = 36;
const HV_DEF: u32 = 37;
const HV_DEMO: u32 = 40; // +i
const HV_ADD: u32 = 49;
const HV_TEST: u32 = 50;
const HV_STOP: u32 = 51;
const HV_WATCH: u32 = 52;
const HV_KEY: u32 = 60; // +i

/// What the engine download thread reports
enum EEv {
    Load(String, f64, f64),
    Hlae(Result<String, String>),
    Ff(Result<String, String>),
}

static QUEUE: Mutex<Vec<EEv>> = Mutex::new(Vec::new());

fn push(e: EEv) {
    if let Ok(mut q) = QUEUE.lock() {
        q.push(e);
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
enum Test {
    #[default]
    Idle,
    Reading,
    Run,
    Ok,
    Err(String),
}

#[derive(Default)]
pub struct SetupUi {
    pub open: bool,
    step: usize,
    back: bool,
    at: Option<Instant>,
    key_at: Option<Instant>,
    scan: Option<Scan>,
    scanning: bool,
    scan_id: u32,
    eng_running: bool,
    hlae: Option<Result<String, String>>,
    ff: Option<Result<String, String>>,
    load: Option<(String, f64, f64)>,
    demo: Option<String>,
    test: Test,
}

#[derive(Debug, Clone)]
pub enum SuMsg {
    Open,
    Go(usize),
    Close,
    Scan,
    Scanned(u32, Box<Scan>),
    Engine,
    Poll,
    DefaultOut,
    DefaultOutGot(String),
    PickDemo,
    Demo(Option<String>),
    Test,
    TestReady(Box<Result<Src, String>>),
    Stop,
    Watch,
}

/// The test moment, carried in a message
#[derive(Clone)]
pub struct Src(clipforge_core::job::Source);

impl std::fmt::Debug for Src {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Src({})", self.0.demo)
    }
}

fn short(p: &str, n: usize) -> String {
    let c: Vec<char> = p.chars().collect();
    if c.len() <= n {
        return p.to_string();
    }
    // keep the start and the end, the middle goes
    let tail = (n / 3).max(4);
    let head = n - tail - 1;
    let end: String = c[c.len() - tail..].iter().collect();
    format!("{}…{end}", c[..head].iter().collect::<String>())
}

fn file_of(p: &str) -> String {
    p.rsplit(['\\', '/']).next().unwrap_or(p).to_string()
}

fn enc_name(e: &str) -> &str {
    if e.contains("nvenc") {
        "NVIDIA NVENC"
    } else if e.contains("amf") {
        "AMD AMF"
    } else if e.contains("qsv") {
        "Intel Quick Sync"
    } else {
        e
    }
}

/// State of a check line
#[derive(Clone, Copy, PartialEq)]
enum St {
    Wait,
    Ok,
    Bad,
    Warn,
}

/// Spinning arc for lines that are still waiting
struct Spin(f32);

impl canvas::Program<Msg> for Spin {
    type State = ();
    fn draw(&self, _: &(), r: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = canvas::Frame::new(r, b.size());
        let c = Point::new(b.width / 2.0, b.height / 2.0);
        let rad = b.width.min(b.height) / 2.0 - 2.0;
        f.stroke(&Path::circle(c, rad), Stroke::default().with_color(ca(ACC, 0.18)).with_width(2.0));
        let arc = Path::new(|p| p.arc(Arc { center: c, radius: rad, start_angle: Radians(self.0), end_angle: Radians(self.0 + 1.9) }));
        f.stroke(&arc, Stroke::default().with_color(col(ACC)).with_width(2.0).with_line_cap(canvas::LineCap::Round));
        vec![f.into_geometry()]
    }
}

impl App {
    /// Open the wizard (first run, or "Run setup again" in Settings)
    pub(crate) fn setup_open(&mut self, step: usize) -> Task<Msg> {
        let s = &mut self.setup;
        s.open = true;
        s.step = step.min(LAST);
        s.back = false;
        s.at = Some(Instant::now());
        s.test = Test::Idle;
        let mut t = vec![self.setup_scan()];
        if self.setup.step == 2 {
            t.push(self.setup_engine());
        }
        Task::batch(t)
    }

    fn setup_scan(&mut self) -> Task<Msg> {
        let s = &mut self.setup;
        s.scanning = true;
        s.scan_id += 1;
        let id = s.scan_id;
        let p = self.settings.paths.clone();
        Task::perform(
            blocking(move || {
                let started = Instant::now();
                let r = clipforge_core::setup::scan(&p.cs2, &p.out);
                // keep the spinner up for a moment instead of a flash
                let left = Duration::from_millis(600).saturating_sub(started.elapsed());
                std::thread::sleep(left);
                r
            }),
            move |r| Msg::Setup(SuMsg::Scanned(id, Box::new(r))),
        )
    }

    /// HLAE then ffmpeg, downloading what's missing; progress comes through the queue
    fn setup_engine(&mut self) -> Task<Msg> {
        let s = &mut self.setup;
        if s.eng_running || (matches!(s.hlae, Some(Ok(_))) && matches!(s.ff, Some(Ok(_)))) {
            return Task::none();
        }
        s.eng_running = true;
        s.load = None;
        let keep_hlae = match &s.hlae {
            Some(Ok(p)) => Some(p.clone()),
            _ => None,
        };
        if keep_hlae.is_none() {
            s.hlae = None;
        }
        s.ff = None;
        let current = self.settings.paths.hlae.clone();
        std::thread::spawn(move || {
            let sink: Sink = Shared::new(|e| {
                if let Ev::Download(what, got, total) = e {
                    push(EEv::Load(what, got, total));
                }
            });
            let hlae = match keep_hlae {
                Some(p) => Ok(p),
                None => clipforge_core::rec::hlae::ensure_hlae(sink.clone(), current),
            };
            push(EEv::Hlae(hlae.clone()));
            let ff = match hlae {
                Ok(h) => clipforge_core::rec::ffmpeg::ensure_ffmpeg(sink, h),
                Err(_) => Err(t!("needs HLAE first").into()),
            };
            push(EEv::Ff(ff));
        });
        Task::none()
    }

    pub(crate) fn setup_sub(&self) -> Option<iced::Subscription<Msg>> {
        let s = &self.setup;
        let waiting = s.open && (s.scanning || s.eng_running || s.test == Test::Reading || s.test == Test::Run);
        // a slow tick is enough for the spinner and keeps the GPU quiet while the game records
        waiting.then(|| iced::time::every(Duration::from_millis(66)).map(|_| Msg::Setup(SuMsg::Poll)))
    }

    /// Transitions that need frames
    pub(crate) fn setup_busy(&self) -> bool {
        let s = &self.setup;
        s.open && (s.at.is_some_and(|t| anim::secs(t, self.now) < 1.0) || s.key_at.is_some_and(|t| anim::secs(t, self.now) < 0.5))
    }

    fn ready(&self, i: usize) -> bool {
        let s = &self.setup;
        match i {
            1 => !s.scanning && s.scan.as_ref().is_some_and(|x| x.cs2.is_some()),
            2 => matches!(s.hlae, Some(Ok(_))) && matches!(s.ff, Some(Ok(_))),
            3 => !s.scanning && s.scan.as_ref().is_some_and(|x| x.out_ok),
            _ => true,
        }
    }

    fn reachable(&self, i: usize) -> bool {
        (0..i).all(|k| self.ready(k))
    }

    fn setup_finish(&mut self) {
        self.setup.open = false;
        self.settings.setup_done = true;
        self.save_settings();
    }

    /// A Settings message changed a path while the wizard is open: check again
    pub(crate) fn setup_after_settings(&mut self, m: &SMsg) -> Task<Msg> {
        if !self.setup.open {
            return Task::none();
        }
        match m {
            SMsg::Path(0, p) | SMsg::Picked(0, Some(p)) if std::path::Path::new(p).is_file() => {
                self.setup.hlae = Some(Ok(p.clone()));
                if !matches!(self.setup.ff, Some(Ok(_))) {
                    return self.setup_engine();
                }
                Task::none()
            }
            SMsg::Path(1 | 2, _) | SMsg::Picked(1 | 2, Some(_)) | SMsg::DefaultPaths(_) => self.setup_scan(),
            SMsg::StartKey(_) => {
                self.setup.key_at = Some(Instant::now());
                Task::none()
            }
            _ => Task::none(),
        }
    }

    /// Follows the test render once it's running
    pub(crate) fn setup_follow(&mut self) {
        if self.setup.test != Test::Run || self.rend.running {
            return;
        }
        self.setup.test = match &self.rend.error {
            Some(e) => Test::Err(e.clone()),
            None => Test::Ok,
        };
        self.setup.at = Some(Instant::now());
    }

    pub(crate) fn setup_escape(&mut self) -> bool {
        if !self.setup.open {
            return false;
        }
        if self.setup.test != Test::Run {
            self.setup_finish();
        }
        true
    }

    pub(crate) fn setup_update(&mut self, m: SuMsg) -> Task<Msg> {
        self.now = Instant::now();
        match m {
            SuMsg::Open => return self.setup_open(0),
            SuMsg::Go(i) => {
                let s = &mut self.setup;
                if i == s.step || i > LAST || s.test == Test::Run || !self.reachable(i) {
                    return Task::none();
                }
                let s = &mut self.setup;
                s.back = i < s.step;
                s.step = i;
                s.at = Some(self.now);
                if i == 2 {
                    return self.setup_engine();
                }
            }
            SuMsg::Close => {
                if self.setup.test != Test::Run {
                    self.setup_finish();
                }
            }
            SuMsg::Scan => return self.setup_scan(),
            SuMsg::Scanned(id, r) => {
                if id != self.setup.scan_id {
                    return Task::none();
                }
                self.setup.scanning = false;
                // found the game somewhere else than Settings say: take that path
                if let Some(c) = r.cs2.clone().filter(|c| *c != self.settings.paths.cs2) {
                    self.settings.paths.cs2 = c;
                    self.save_settings();
                    self.setup.scan = Some(*r);
                    return self.relink();
                }
                self.setup.scan = Some(*r);
            }
            SuMsg::Engine => {
                self.setup.hlae = None;
                return self.setup_engine();
            }
            SuMsg::Poll => {
                let evs: Vec<EEv> = QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
                let mut gpu = false;
                for e in evs {
                    let s = &mut self.setup;
                    match e {
                        EEv::Load(what, got, total) => s.load = Some((what, got, total)),
                        EEv::Hlae(r) => {
                            s.load = None;
                            if let Ok(p) = &r {
                                if *p != self.settings.paths.hlae {
                                    self.settings.paths.hlae = p.clone();
                                    self.save_settings();
                                }
                            }
                            self.setup.hlae = Some(r);
                        }
                        EEv::Ff(r) => {
                            s.load = None;
                            s.eng_running = false;
                            gpu = r.is_ok();
                            s.ff = Some(r);
                        }
                    }
                }
                // ffmpeg is in place: see which hardware encoder works
                if gpu {
                    return self.detect_gpu();
                }
            }
            SuMsg::DefaultOut => return Task::perform(blocking(|| clipforge_core::settings::default_paths().out), |o| Msg::Setup(SuMsg::DefaultOutGot(o))),
            SuMsg::DefaultOutGot(o) => {
                self.settings.paths.out = o;
                self.save_settings();
                return self.setup_scan();
            }
            SuMsg::PickDemo => {
                return Task::perform(
                    blocking(|| rfd::FileDialog::new().add_filter("CS2 demo", &clipforge_core::demofile::EXTS).pick_file().map(|p| p.to_string_lossy().into_owned())),
                    |p| Msg::Setup(SuMsg::Demo(p)),
                );
            }
            SuMsg::Demo(Some(p)) => self.setup.demo = Some(p),
            SuMsg::Demo(None) => {}
            SuMsg::Test => {
                let Some(path) = self.chosen_demo() else { return Task::none() };
                if self.rend.running || matches!(self.setup.test, Test::Reading | Test::Run) {
                    return Task::none();
                }
                self.setup.test = Test::Reading;
                let cs2 = self.cs2_path();
                let read = move || clipforge_core::setup::test_source(&clipforge_core::demofile::open_demo(&path, cs2.as_deref())?).map(Src);
                return Task::perform(blocking(read), |r| Msg::Setup(SuMsg::TestReady(Box::new(r))));
            }
            SuMsg::TestReady(r) => {
                if self.setup.test != Test::Reading {
                    return Task::none();
                }
                match *r {
                    Err(e) => self.setup.test = Test::Err(e),
                    Ok(Src(src)) => {
                        // plain 5 seconds: no effects, replays or merging, so only the basics are tested
                        let mut clip = self.clip.clone();
                        clip.fx = clipforge_core::clip::Fx { cam_victim: false, replay_mark: false, ..Default::default() };
                        clip.voice = "none".into();
                        clip.music = None;
                        clip.fps = 60;
                        clip.blur = false;
                        clip.cut_gaps = false;
                        clip.phone = false;
                        clip.merge = clipforge_core::clip::Merge { on: false, keep: false };
                        let p = &self.settings.paths;
                        let inp = Input {
                            sources: vec![src],
                            order: vec![],
                            clip,
                            hlae: p.hlae.clone(),
                            cs2: p.cs2.clone(),
                            out: p.out.clone(),
                            start_key: self.settings.start_key.clone(),
                            gpu: self.gpu.clone().flatten(),
                        };
                        self.setup.test = Test::Run;
                        return self.launch_input(inp);
                    }
                }
            }
            SuMsg::Stop => {
                self.setup.test = Test::Idle;
                return self.render_update(crate::render_view::RMsg::Stop);
            }
            SuMsg::Watch => {
                self.setup_finish();
                return self.update(Msg::Tab(crate::tab::HIGHLIGHTS));
            }
        }
        Task::none()
    }

    fn chosen_demo(&self) -> Option<String> {
        self.setup.demo.clone().or_else(|| self.arc.list.first().map(|d| d.path.clone()))
    }

    fn key_label(&self) -> &'static str {
        START_KEYS.iter().find(|k| k.0 == self.settings.start_key).map_or("F10", |k| k.1)
    }

    // ---------- view ----------

    fn su_hover<'a>(&self, e: impl Into<Element<'a, Msg>>, id: u32, msg: Option<Msg>) -> Element<'a, Msg> {
        let m = mouse_area(e).on_enter(Msg::Hover(H::Su(id), true)).on_exit(Msg::Hover(H::Su(id), false));
        match msg {
            Some(msg) => m.on_press(msg).interaction(mouse::Interaction::Pointer).into(),
            None => m.into(),
        }
    }

    /// Quiet button: text with a border
    fn su_btn<'a>(&self, id: u32, label: String, msg: Msg) -> Element<'a, Msg> {
        let h = self.hv(H::Su(id));
        let b = container(text(label).font(UI_M).size(13.5).color(mix(col(TEXT), Color::WHITE, h))).padding([9, 16]).style(move |_| container::Style {
            background: Some(Background::Color(white(0.03 + 0.04 * h))),
            border: Border { color: mix(col(LINE_HI), ca(ACC, 0.6), h), width: 1.0, radius: 10.0.into() },
            ..Default::default()
        });
        self.su_hover(b, id, Some(msg))
    }

    /// Link-like button: accent text, underline on hover
    fn su_link<'a>(&self, id: u32, label: String, msg: Msg) -> Element<'a, Msg> {
        let h = self.hv(H::Su(id));
        let t = text(label).font(MONO).size(12).color(mix(col(ACC), Color::WHITE, h * 0.5));
        let line = container(Space::new()).width(Length::Fill).height(1).style(move |_| crate::bg(ca(ACC, 0.25 + 0.5 * h)));
        self.su_hover(column![t, line].spacing(2).width(Length::Shrink), id, Some(msg))
    }

    /// Item i of the current page comes in after the page itself
    fn su_in(&self, i: usize) -> f32 {
        self.setup.at.map_or(1.0, |t| anim::progress(t, self.now, 0.06 + i as f32 * 0.05, 0.42, OUT))
    }

    fn su_rise<'a>(&self, e: impl Into<Element<'a, Msg>>, i: usize) -> Element<'a, Msg> {
        let p = self.su_in(i);
        crate::shift::shift(e, Vector::new(0.0, (1.0 - p) * 10.0)).veil(Color { a: (1.0 - p) * 0.9, ..col(PANEL) }, 12.0).into()
    }

    /// A check line: spinner / tick / cross / warning, title, detail, actions on the right
    fn status<'a>(&self, st: St, title: String, sub: Option<String>, acts: Vec<Element<'a, Msg>>) -> Element<'a, Msg> {
        let c = match st {
            St::Wait => col(ACC),
            St::Ok => col(TEAL),
            St::Bad => col(RED),
            St::Warn => col(WARN),
        };
        let icon: Element<Msg> = if st == St::Wait {
            let a = anim::secs(self.setup.at.unwrap_or(self.now), Instant::now()) * 5.5;
            cv(Spin(a)).width(26).height(26).into()
        } else {
            let g = match st {
                St::Ok => "✓",
                St::Bad => "✕",
                _ => "!",
            };
            container(text(g).font(MONO_B).size(13).color(c)).center_x(26).center_y(26).style(move |_| container::Style {
                background: Some(Background::Color(fade(c, 0.12))),
                border: Border { color: fade(c, 0.5), width: 1.0, radius: 13.0.into() },
                ..Default::default()
            }).into()
        };
        let mut txt = column![text(title).font(UI_M).size(14.5).color(col(TEXT))].spacing(3);
        if let Some(s) = sub {
            txt = txt.push(text(s).font(MONO).size(11.5).color(col(DIM)));
        }
        let mut r = row![icon, txt.width(Length::Fill)].spacing(14).align_y(iced::Alignment::Center);
        for a in acts {
            r = r.push(a);
        }
        let edge = if st == St::Wait { col(LINE_HI) } else { fade(c, 0.35) };
        container(r)
            .padding([12, 16])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(white(0.025))),
                border: Border { color: edge, width: 1.0, radius: 12.0.into() },
                ..Default::default()
            })
            .into()
    }

    fn su_bar<'a>(&self, got: f64, total: f64) -> Element<'a, Msg> {
        let p = if total > 0.0 { (got / total).clamp(0.0, 1.0) as f32 } else { 0.1 };
        let n = (p * 1000.0).round().max(1.0) as u16;
        let fill = container(Space::new()).width(Length::FillPortion(n)).height(4).style(|_| container::Style {
            background: Some(crate::grad(1.0)),
            border: Border { radius: 2.0.into(), ..Default::default() },
            ..Default::default()
        });
        let rest = Space::new().width(Length::FillPortion(1000u16.saturating_sub(n).max(1)));
        container(row![fill, rest]).width(Length::Fill).style(|_| container::Style {
            background: Some(Background::Color(white(0.06))),
            border: Border { radius: 2.0.into(), ..Default::default() },
            ..Default::default()
        })
        .into()
    }

    fn kicker<'a>(&self, s: String) -> Element<'a, Msg> {
        text(s.to_uppercase()).font(MONO).size(11).color(col(ACC)).into()
    }

    fn head<'a>(&self, s: String) -> Element<'a, Msg> {
        text(s).font(UI_B).size(30).color(Color::WHITE).into()
    }

    fn lead<'a>(&self, s: String) -> Element<'a, Msg> {
        text(s).size(14.5).color(col(0xc4c4d0)).line_height(1.5).into()
    }

    fn note<'a>(&self, s: String) -> Element<'a, Msg> {
        text(s).font(MONO).size(11).color(col(DIM)).line_height(1.45).into()
    }

    fn step_of(&self, i: usize) -> String {
        t!("step {n} of {all}", n = i, all = LAST)
    }

    fn page_hello(&self) -> Vec<Element<'_, Msg>> {
        let mut tiles = row![].spacing(12);
        for (i, (t, s)) in [
            (t!("Finds CS2"), t!("in every Steam library")),
            (t!("Gets HLAE"), t!("downloads it if it's missing")),
            (t!("5-second test"), t!("to be sure it all works")),
        ]
        .into_iter()
        .enumerate()
        {
            let tile = container(column![text(t).font(UI_M).size(14.5).color(Color::WHITE), text(s).font(MONO).size(11).color(col(DIM))].spacing(4))
                .padding([14, 16])
                .width(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(white(0.03))),
                    border: Border { color: col(LINE_HI), width: 1.0, radius: 12.0.into() },
                    ..Default::default()
                });
            tiles = tiles.push(self.su_rise(tile, 3 + i));
        }
        let cur = clipforge_core::i18n::current();
        let mut langs = row![text(t!("language")).font(MONO).size(11).color(col(DIM))].spacing(8).align_y(iced::Alignment::Center);
        for (i, (k, l, on)) in [("ru", "Русский", cur == clipforge_core::i18n::Lang::Ru), ("en", "English", cur == clipforge_core::i18n::Lang::En)].into_iter().enumerate() {
            langs = langs.push(self.pill(H::Su(HV_LANG + i as u32), l, on, Msg::Settings(SMsg::Lang(k))));
        }
        vec![
            self.kicker(t!("first run").into()),
            column![self.head(t!("Let's set up FragLight").into()), text(t!("in a minute")).font(UI_B).size(30).color(col(ACC))].into(),
            self.lead(t!("I'll check that the game and the recording engine are in place, we'll pick a folder and a key, and at the end record a 5-second test from a demo. Almost everything is found on its own.").into()),
            tiles.into(),
            langs.into(),
        ]
    }

    fn page_game(&self) -> Vec<Element<'_, Msg>> {
        let s = &self.setup;
        let mut v = vec![
            self.kicker(self.step_of(1)),
            self.head(t!("Looking for CS2").into()),
            self.lead(t!("FragLight plays the demo in the game itself and records frames straight from the engine, so it needs CS2 installed from Steam.").into()),
        ];
        match &s.scan {
            None => v.push(self.status(St::Wait, t!("Looking through Steam libraries...").into(), None, vec![])),
            _ if s.scanning => v.push(self.status(St::Wait, t!("Looking through Steam libraries...").into(), None, vec![])),
            Some(Scan { cs2: Some(c), .. }) => {
                v.push(self.status(St::Ok, t!("CS2 found").into(), Some(short(c, 60)), vec![self.su_link(HV_PICK + 1, t!("another path").into(), Msg::Settings(SMsg::Pick(1)))]))
            }
            Some(sc) => {
                let sub = if sc.steam { t!("Steam is here, but the game isn't in its libraries") } else { t!("Steam wasn't found either") };
                v.push(self.status(St::Bad, t!("CS2 not found").into(), Some(sub.into()), vec![]));
                let help = container(
                    column![
                        text(t!("What to do")).font(UI_M).size(14).color(Color::WHITE),
                        text(t!("1. Install CS2 in Steam (it's free) and press \"Check again\"")).size(13.5).color(col(TEXT)),
                        text(t!("2. Or point to cs2.exe yourself: game folder → game → bin → win64 → cs2.exe")).size(13.5).color(col(TEXT)),
                        row![
                            self.go_btn(H::Su(HV_PICK + 1), t!("Point to cs2.exe").into(), true, Msg::Settings(SMsg::Pick(1))),
                            self.su_btn(HV_SCAN, t!("Check again").into(), Msg::Setup(SuMsg::Scan)),
                        ]
                        .spacing(10)
                        .align_y(iced::Alignment::Center),
                    ]
                    .spacing(8),
                )
                .padding(16)
                .width(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(white(0.02))),
                    border: Border { color: col(LINE), width: 1.0, radius: 12.0.into() },
                    ..Default::default()
                });
                v.push(help.into());
            }
        }
        v
    }

    fn page_engine(&self) -> Vec<Element<'_, Msg>> {
        let s = &self.setup;
        let mut v = vec![
            self.kicker(self.step_of(2)),
            self.head(t!("Recording engine").into()),
            self.lead(t!("HLAE drives the game and the camera and records frames, ffmpeg turns them into a video. Nothing to install by hand: whatever's missing, I'll download.").into()),
        ];
        let loading = |what: &str| s.load.as_ref().filter(|l| l.0 == what);
        let mb = |got: f64, total: f64| if total > 0.0 { format!("{got:.0} / {total:.0} MB") } else { format!("{got:.0} MB") };
        // HLAE
        v.push(match &s.hlae {
            None => match loading("hlae") {
                Some((_, got, total)) => {
                    column![self.status(St::Wait, t!("Downloading HLAE").into(), Some(mb(*got, *total)), vec![]), self.su_bar(*got, *total)].spacing(6).into()
                }
                None => self.status(St::Wait, t!("Looking for HLAE...").into(), None, vec![]),
            },
            Some(Ok(p)) => self.status(St::Ok, "HLAE".into(), Some(short(p, 60)), vec![self.su_link(HV_PICK, t!("another path").into(), Msg::Settings(SMsg::Pick(0)))]),
            Some(Err(e)) => self.status(
                St::Bad,
                t!("HLAE didn't download").into(),
                Some(e.clone()),
                vec![self.su_btn(HV_RETRY, t!("Retry").into(), Msg::Setup(SuMsg::Engine)), self.su_link(HV_PICK, t!("point to HLAE.exe").into(), Msg::Settings(SMsg::Pick(0)))],
            ),
        });
        // ffmpeg
        v.push(match &s.ff {
            None => match loading("ffmpeg") {
                Some((_, got, total)) => {
                    column![self.status(St::Wait, t!("Downloading ffmpeg").into(), Some(mb(*got, *total)), vec![]), self.su_bar(*got, *total)].spacing(6).into()
                }
                None => {
                    let t = if matches!(s.hlae, Some(Ok(_))) { t!("Looking for ffmpeg...") } else { t!("ffmpeg comes after HLAE") };
                    self.status(St::Wait, t.into(), None, vec![])
                }
            },
            Some(Ok(_)) => {
                let sub = match &self.gpu {
                    Some(Some(g)) => t!("encodes on the graphics card: {name}", name = enc_name(g)),
                    Some(None) => t!("encodes on the processor").into(),
                    None => t!("ready").into(),
                };
                self.status(St::Ok, "ffmpeg".into(), Some(sub), vec![])
            }
            Some(Err(e)) => self.status(St::Bad, t!("ffmpeg didn't download").into(), Some(e.clone()), vec![self.su_btn(HV_RETRY, t!("Retry").into(), Msg::Setup(SuMsg::Engine))]),
        });
        v.push(self.note(t!("CS2 starts through HLAE with -insecure: VAC is off in that copy of the game, so it won't join VAC servers. That's expected, FragLight closes the game after recording.").into()));
        v
    }

    fn page_folder(&self) -> Vec<Element<'_, Msg>> {
        let s = &self.setup;
        let out = self.settings.paths.out.clone();
        let h = self.hv(H::Su(HV_FOLDER));
        let name = if out.trim().is_empty() { t!("no folder picked").to_string() } else { file_of(&out) };
        let folder = container(
            row![
                column![text(name).font(UI_M).size(16).color(Color::WHITE), text(short(&out, 70)).font(MONO).size(11.5).color(col(DIM))].spacing(3).width(Length::Fill),
                text(t!("Change")).font(MONO).size(12).color(mix(col(ACC), Color::WHITE, h * 0.5)),
            ]
            .spacing(14)
            .align_y(iced::Alignment::Center),
        )
        .padding([14, 18])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(white(0.03 + 0.03 * h))),
            border: Border { color: mix(col(LINE_HI), ca(ACC, 0.6), h), width: 1.0, radius: 12.0.into() },
            ..Default::default()
        });
        let mut v = vec![
            self.kicker(self.step_of(3)),
            self.head(t!("Where clips go").into()),
            self.lead(t!("Finished highlights land here. While recording, raw frames sit next to them for a while, so the drive needs free space; an SSD is best.").into()),
            self.su_hover(folder, HV_FOLDER, Some(Msg::Settings(SMsg::Pick(2)))),
        ];
        v.push(match &s.scan {
            None => self.status(St::Wait, t!("Checking the folder...").into(), None, vec![]),
            _ if s.scanning => self.status(St::Wait, t!("Checking the folder...").into(), None, vec![]),
            Some(sc) if sc.out_ok => {
                let low = sc.free_gb.is_some_and(|g| g < 10.0);
                let sub = sc.free_gb.map(|g| {
                    let free = t!("{gb} GB free", gb = format!("{g:.1}"));
                    if low { format!("{free} · {}", t!("long videos need 10+ GB")) } else { free }
                });
                self.status(if low { St::Warn } else { St::Ok }, if low { t!("Space is a bit low") } else { t!("The folder is fine") }.into(), sub, vec![])
            }
            Some(_) => self.status(St::Bad, t!("Can't write to this folder").into(), Some(t!("pick another one, for example in Videos or on another drive").into()), vec![]),
        });
        v.push(self.su_link(HV_DEF, t!("back to the default folder").into(), Msg::Setup(SuMsg::DefaultOut)));
        v
    }

    fn page_key(&self) -> Vec<Element<'_, Msg>> {
        let p = self.setup.key_at.map_or(1.0, |t| anim::progress(t, self.now, 0.0, 0.4, anim::POP));
        let cap = container(text(self.key_label()).font(MONO_B).size(28).color(Color::WHITE))
            .padding([16, 28])
            .style(move |_| container::Style {
                background: Some(Background::Color(white(0.05))),
                border: Border { color: ca(ACC, 0.35 + 0.4 * (1.0 - p)), width: 1.0, radius: 14.0.into() },
                shadow: sh(Shadow { color: ca(0x7c6cff, 0.35 * (1.0 - p) + 0.12), offset: Vector::new(0.0, 6.0), blur_radius: 22.0 }),
                ..Default::default()
            });
        let cap = crate::shift::shift(cap, Vector::new(0.0, (1.0 - p) * -6.0));
        let k = &self.settings.start_key;
        let mut keys = column![].spacing(8);
        for (ri, chunk) in START_KEYS.chunks(6).enumerate() {
            keys = keys.push(row(chunk.iter().enumerate().map(|(i, (id, l))| self.pill(H::Su(HV_KEY + (ri * 6 + i) as u32), l, k == id, Msg::Settings(SMsg::StartKey(id))))).spacing(8));
        }
        vec![
            self.kicker(self.step_of(4)),
            self.head(t!("Recording key").into()),
            self.lead(t!("CS2 opens the demo and waits. Recording starts only when you press this key, so you can finish watching in peace. A hint shows over the game, it doesn't end up in the video.").into()),
            row![cap, text(t!("press it in game, then you can minimize it")).font(MONO).size(11.5).color(col(DIM))].spacing(18).align_y(iced::Alignment::Center).into(),
            keys.into(),
            self.note(t!("pick a key that isn't bound to anything in CS2, otherwise its action fires along with the recording").into()),
        ]
    }

    fn page_test(&self) -> Vec<Element<'_, Msg>> {
        let s = &self.setup;
        let key = self.key_label();
        match &s.test {
            Test::Ok => {
                let mut recap = row![].spacing(10);
                let p = &self.settings.paths;
                for (i, (k, v)) in [
                    (t!("Game"), file_of(&p.cs2)),
                    (t!("Recording"), "HLAE + ffmpeg".to_string()),
                    (t!("Folder"), file_of(&p.out)),
                    (t!("Key"), key.to_string()),
                ]
                .into_iter()
                .enumerate()
                {
                    let c = container(column![text(k.to_uppercase()).font(MONO).size(10.5).color(col(DIM)), text(v).font(UI_M).size(14).color(Color::WHITE)].spacing(4))
                        .padding([12, 14])
                        .width(Length::Fill)
                        .style(|_| container::Style {
                            background: Some(Background::Color(fade(col(TEAL), 0.05))),
                            border: Border { color: fade(col(TEAL), 0.25), width: 1.0, radius: 12.0.into() },
                            ..Default::default()
                        });
                    recap = recap.push(self.su_rise(c, 2 + i));
                }
                vec![
                    self.kicker(self.step_of(5)),
                    row![self.head(t!("Everything works").into()), text("✓").font(MONO_B).size(30).color(col(TEAL))].spacing(12).align_y(iced::Alignment::Center).into(),
                    recap.into(),
                    self.lead(t!("The clip is recorded and waiting in Highlights. From now on drop any demo on the Demo tab and FragLight finds the best moments itself.").into()),
                    row![self.go_btn(H::Su(HV_WATCH), t!("Watch the clip").into(), true, Msg::Setup(SuMsg::Watch))].into(),
                ]
            }
            Test::Run | Test::Reading => {
                let r = &self.rend;
                let phase = r.overlay.as_ref().map(|o| o.phase);
                let title = if s.test == Test::Reading {
                    if self.chosen_demo().is_some_and(|p| clipforge_core::demofile::is_packed(&p)) { t!("Unpacking and reading the demo...") } else { t!("Reading the demo...") }.to_string()
                } else if !r.stage.is_empty() {
                    r.stage.clone()
                } else if let Some((what, got, total)) = &r.download {
                    t!("downloading {what}: {got} / {total} MB", what, got = format!("{got:.1}"), total = format!("{total:.1}"))
                } else if phase == Some("load") {
                    t!("The demo is loading in CS2").into()
                } else if phase == Some("wait") {
                    t!("The demo is loaded: press {key} in the game", key).into()
                } else if r.progress > 0.0 {
                    t!("Recording and assembling the clip...").into()
                } else {
                    t!("Opening CS2 with the demo...").into()
                };
                let pct = r.progress.clamp(0.0, 100.0);
                let mut col_ = column![
                    self.status(St::Wait, title, Some(format!("{pct:.0}%")), vec![self.su_link(HV_STOP, t!("stop").into(), Msg::Setup(SuMsg::Stop))]),
                    self.su_bar(pct as f64, 100.0),
                ]
                .spacing(8);
                if s.test == Test::Run && pct <= 0.0 {
                    col_ = col_.push(
                        container(text(t!("When the demo loads, press {key} in the game", key)).font(UI_M).size(15).color(Color::WHITE))
                            .padding([12, 16])
                            .width(Length::Fill)
                            .style(|_| container::Style {
                                background: Some(Background::Color(ca(ACC, 0.08))),
                                border: Border { color: ca(ACC, 0.45), width: 1.0, radius: 12.0.into() },
                                ..Default::default()
                            }),
                    );
                    col_ = col_.push(self.note(t!("the first CS2 start through HLAE can take a minute or two").into()));
                }
                vec![self.kicker(self.step_of(5)), self.head(t!("Test 5 seconds").into()), col_.into()]
            }
            Test::Idle | Test::Err(_) => {
                let mut v = vec![
                    self.kicker(self.step_of(5)),
                    self.head(t!("Test 5 seconds").into()),
                    self.lead(t!("I'll take the best kill from a demo and record exactly 5 seconds without effects. That shows right away that the game, HLAE and the video assembly get along. You can skip it.").into()),
                ];
                if let Test::Err(e) = &s.test {
                    v.push(self.status(St::Bad, t!("The test didn't pass").into(), Some(e.clone()), vec![]));
                }
                let chosen = self.chosen_demo();
                let mut demos = row![].spacing(10);
                let mut shown: Vec<String> = Vec::new();
                for (i, d) in self.arc.list.iter().take(3).enumerate() {
                    let title = if !d.title.is_empty() { d.title.clone() } else { d.info.as_ref().map(|x| x.map.clone()).filter(|m| !m.is_empty()).unwrap_or_else(|| d.file.clone()) };
                    let sub = d.info.as_ref().filter(|x| !x.map.is_empty()).map_or_else(|| t!("{n} moments", n = d.clips.map_or("?".into(), |c| c.to_string())), |_| short(&d.file, 20));
                    shown.push(d.path.clone());
                    demos = demos.push(self.demo_tile(HV_DEMO + i as u32, short(&title, 24), sub, chosen.as_deref() == Some(d.path.as_str()), Msg::Setup(SuMsg::Demo(Some(d.path.clone())))));
                }
                if let Some(c) = chosen.as_ref().filter(|c| !shown.contains(c)) {
                    demos = demos.push(self.demo_tile(HV_DEMO + 9, short(&file_of(c), 24), t!("picked").into(), true, Msg::Nop));
                }
                demos = demos.push(self.demo_tile(HV_ADD, format!("+ {}", t!("Pick a .dem")), t!("from disk").into(), false, Msg::Setup(SuMsg::PickDemo)));
                v.push(demos.into());
                if chosen.is_none() {
                    v.push(self.note(t!("No demo at hand? Download your last match on Home (Premier, MM or FACEIT), or skip the test.").into()));
                }
                let label = if matches!(s.test, Test::Err(_)) { t!("Try again") } else { t!("Record 5 seconds") };
                v.push(row![self.go_btn(H::Su(HV_TEST), label.into(), chosen.is_some() && !self.rend.running, Msg::Setup(SuMsg::Test))].into());
                v
            }
        }
    }

    fn demo_tile<'a>(&self, id: u32, title: String, sub: String, on: bool, msg: Msg) -> Element<'a, Msg> {
        let h = if on { 0.0 } else { self.hv(H::Su(id)) };
        let sl = self.sel(H::Su(id), on);
        let b = container(column![text(title).font(UI_M).size(13.5).color(mix(col(TEXT), Color::WHITE, sl)), text(sub).font(MONO).size(10.5).color(col(DIM))].spacing(3))
            .padding([11, 14])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02 + 0.03 * h), ca(ACC, 0.1), sl))),
                border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 11.0.into() },
                ..Default::default()
            });
        self.su_hover(b, id, Some(msg))
    }

    fn rail(&self) -> Element<'_, Msg> {
        let s = &self.setup;
        let mark = container(cv(crate::draw::Mark).width(26).height(26)).style(|_| container::Style {
            border: Border { radius: 8.0.into(), ..Default::default() },
            background: Some(Background::Color(ca(0x7c6cff, 0.6))),
            ..Default::default()
        });
        let brand = row![mark, text("FragLight").font(UI_B).size(17).color(col(TEXT))].spacing(10).align_y(iced::Alignment::Center);
        let mut steps = column![].spacing(0);
        for (i, name) in STEPS.iter().enumerate() {
            let done = i < s.step || (i == LAST && s.test == Test::Ok);
            let cur = i == s.step;
            let can = self.reachable(i) && s.test != Test::Run;
            let id = HV_STEP + i as u32;
            let h = if can && !cur { self.hv(H::Su(id)) } else { 0.0 };
            let on = self.sel(H::Su(100 + i as u32), cur);
            let ok = self.sel(H::Su(110 + i as u32), done);
            let ring = mix(mix(col(LINE_HI), col(ACC), on), col(TEAL), ok);
            let dot = container(text(if done { "✓".to_string() } else { (i + 1).to_string() }).font(MONO_B).size(11.5).color(mix(mix(col(DIM), Color::WHITE, on), col(TEAL), ok)))
                .center_x(26)
                .center_y(26)
                .style(move |_| container::Style {
                    background: Some(Background::Color(mix(mix(white(0.02), ca(ACC, 0.16), on), fade(col(TEAL), 0.1), ok))),
                    border: Border { color: ring, width: 1.0, radius: 13.0.into() },
                    shadow: sh(Shadow { color: ca(0x7c6cff, 0.4 * on), offset: Vector::ZERO, blur_radius: 12.0 }),
                    ..Default::default()
                });
            let label = text(clipforge_core::i18n::tr(name)).font(if cur { UI_M } else { crate::UI }).size(14).color(mix(mix(col(DIM), col(TEXT), h.max(ok * 0.7)), Color::WHITE, on));
            let item = container(row![dot, label].spacing(12).align_y(iced::Alignment::Center)).padding([5, 8]).width(Length::Fill).style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.025 * h), white(0.04), on))),
                border: Border { radius: 10.0.into(), ..Default::default() },
                ..Default::default()
            });
            steps = steps.push(self.su_hover(item, id, can.then_some(Msg::Setup(SuMsg::Go(i)))));
            if i < LAST {
                let filled = self.sel(H::Su(120 + i as u32), i < s.step);
                let link = container(Space::new()).width(2).height(12).style(move |_| crate::bg(mix(col(LINE_HI), fade(col(TEAL), 0.7), filled)));
                steps = steps.push(container(link).padding(Padding { left: 20.0, ..Padding::ZERO }));
            }
        }
        container(
            column![brand, steps, space::vertical(), text(t!("you can change everything later in Settings")).font(MONO).size(10.5).color(col(DIM)).line_height(1.45)]
                .spacing(28)
                .height(Length::Fill),
        )
        .padding([26, 20])
        .width(230)
        .height(Length::Fill)
        .style(|_| container::Style { background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.18))), ..Default::default() })
        .into()
    }

    fn foot(&self) -> Element<'_, Msg> {
        let s = &self.setup;
        let mut r = row![].spacing(10).align_y(iced::Alignment::Center);
        if s.step > 0 && s.test != Test::Run {
            r = r.push(self.su_btn(HV_BACK, format!("← {}", t!("Back")), Msg::Setup(SuMsg::Go(s.step - 1))));
        }
        if s.step == 0 {
            r = r.push(self.su_btn(HV_SKIP, t!("Skip, I'll set it up myself").into(), Msg::Setup(SuMsg::Close)));
        }
        r = r.push(space::horizontal());
        if s.step == LAST {
            match s.test {
                Test::Ok => r = r.push(self.go_btn(H::Su(HV_NEXT), format!("{} →", t!("Start using it")), true, Msg::Setup(SuMsg::Close))),
                Test::Run | Test::Reading => {}
                _ => r = r.push(self.su_btn(HV_NEXT, t!("Skip the test and start").into(), Msg::Setup(SuMsg::Close))),
            }
        } else {
            let label = if s.step == 0 { t!("Let's go") } else { t!("Next") };
            r = r.push(self.go_btn(H::Su(HV_NEXT), format!("{label} →"), self.ready(s.step), Msg::Setup(SuMsg::Go(s.step + 1))));
        }
        container(r)
            .padding([16, 32])
            .width(Length::Fill)
            .style(|_| container::Style { border: Border { color: col(LINE), width: 0.0, radius: 0.0.into() }, ..Default::default() })
            .into()
    }

    /// The wizard over the whole window
    pub(crate) fn setup_modal(&self) -> Option<Element<'_, Msg>> {
        let s = &self.setup;
        if !s.open && self.modal_p(5) <= 0.01 {
            return None;
        }
        let items = match s.step {
            0 => self.page_hello(),
            1 => self.page_game(),
            2 => self.page_engine(),
            3 => self.page_folder(),
            4 => self.page_key(),
            _ => self.page_test(),
        };
        let mut page = column![].spacing(18).max_width(640);
        for (i, e) in items.into_iter().enumerate() {
            page = page.push(self.su_rise(e, i));
        }
        // the page slides in from the side it's coming from
        let p = s.at.map_or(1.0, |t| anim::progress(t, self.now, 0.0, 0.4, OUT));
        let dx = if s.back { -32.0 } else { 32.0 } * (1.0 - p);
        let page = crate::shift::shift(container(page).padding(Padding { top: 40.0, left: 40.0, right: 40.0, bottom: 10.0 }), Vector::new(dx, 0.0));

        let close = {
            let id = H::Su(HV_CLOSE);
            let h = self.hv(id);
            let locked = s.test == Test::Run;
            let b = container(text("✕").size(13).color(mix(col(DIM), col(TEXT), h))).center_x(32).center_y(32).style(move |_| container::Style {
                background: Some(Background::Color(white(0.03 * h))),
                border: Border { radius: 9.0.into(), ..Default::default() },
                ..Default::default()
            });
            self.su_hover(b, HV_CLOSE, (!locked).then_some(Msg::Setup(SuMsg::Close)))
        };
        let line = container(Space::new()).width(Length::Fill).height(1).style(|_| crate::bg(col(LINE)));
        let main = column![
            container(close).width(Length::Fill).align_x(iced::Alignment::End).padding(Padding { top: 12.0, right: 12.0, ..Padding::ZERO }),
            container(iced::widget::scrollable(page).height(Length::Fill)).height(Length::Fill),
            line,
            self.foot(),
        ]
        .width(Length::Fill)
        .height(Length::Fill);
        let vline = container(Space::new()).width(1).height(Length::Fill).style(|_| crate::bg(col(LINE)));
        let panel = container(row![self.rail(), vline, main]).width(980).height(640).clip(true).style(|_| container::Style {
            background: Some(Background::Color(col(PANEL))),
            border: Border { color: col(LINE_HI), width: 1.0, radius: 18.0.into() },
            shadow: sh(Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.55), offset: Vector::new(0.0, 24.0), blur_radius: 60.0 }),
            ..Default::default()
        });
        let mp = self.modal_p(5);
        let back = container(self.pop(5, panel, Vector::new(0.0, 24.0))).center(Length::Fill).style(move |_| crate::bg(Color::from_rgba(0.02, 0.02, 0.04, 0.72 * mp)));
        // the backdrop eats clicks so nothing behind the wizard reacts
        Some(mouse_area(back).on_press(Msg::Nop).into())
    }
}
