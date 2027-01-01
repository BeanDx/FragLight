// Settings: paths, default video format, recording hotkey, FACEIT and match players, language, system check.
use crate::{App, H, Link, Msg, anim, blocking, ca, col, fade, mix, sh, white};
use crate::{ACC, DIM, LINE, LINE_HI, MONO, MONO_B, RED, TEAL, TEXT, UI, UI_M};
use anim::Tween;
use clipforge_core::settings::{self, RATIOS, RESOLUTIONS, START_KEYS};
use clipforge_core::system::{self, SystemInfo};
use iced::advanced::widget::{self, Operation, operation};
use iced::widget::{Space, canvas, column, container, mouse_area, row, space, text, text_input};
use iced::{Background, Border, Color, Element, Length, Padding, Point, Rectangle, Shadow, Size, Task, Vector, mouse};
use std::time::Instant;

const PATH_LABELS: [&str; 3] = ["HLAE.exe", "cs2.exe", "where to save highlights"];

/// How the window is drawn: id, name, what it's good for
const GPU: [(&str, &str, &str); 5] = [
    ("auto", "Auto", "Vulkan, and if it can't start, the CPU. Right for most PCs."),
    ("vulkan", "Vulkan", "Least memory and no load when idle. If on AMD the window flickers or goes black, try DirectX 12."),
    ("dx12", "DirectX 12", "The native Windows way. A good choice if Vulkan acts up with your driver."),
    ("gl", "OpenGL", "Old and the most compatible: for old graphics cards and drivers. The 3D preview may not work."),
    ("cpu", "CPU", "No graphics card at all: slower and loads the processor, the 3D preview doesn't work. Only if nothing else does."),
];

#[derive(Debug, Clone)]
pub enum SMsg {
    Path(u8, String),
    Pick(u8),
    Picked(u8, Option<String>),
    ResetPaths,
    DefaultPaths(Box<settings::Paths>),
    Aspect(&'static str),
    Res(&'static str),
    Stretch(bool),
    StartKey(&'static str),
    FaceitKey(String),
    LobbyMem(bool),
    Lang(&'static str),
    SysCheck,
    Diag,
    DiagDone(Result<String, String>),
    /// CS2 build seen at start, and whether it changed since the last start
    GameBuild(Option<(clipforge_core::gamever::Build, bool)>),
    SysInfo(Box<SystemInfo>),
    Linked(Link),
    Scrolled,
    Go(usize),
    Measured(Box<Measured>),
    Gpu(&'static str),
    Restart,
    /// renders by everyone (None: the counter service didn't answer)
    Renders(Option<u64>),
}

impl App {
    fn path_mut(&mut self, k: u8) -> &mut String {
        let p = &mut self.settings.paths;
        match k {
            0 => &mut p.hlae,
            1 => &mut p.cs2,
            _ => &mut p.out,
        }
    }

    pub(crate) fn save_settings(&self) {
        let _ = settings::save(&self.settings);
    }

    /// The CS2 path changed: drop the game data config there
    pub(crate) fn relink(&self) -> Task<Msg> {
        let cs2 = self.settings.paths.cs2.trim().to_string();
        if !settings::exists(&cs2) {
            return Task::none();
        }
        Task::perform(blocking(move || crate::link_cs2(&cs2)), |l| Msg::Settings(SMsg::Linked(l)))
    }

    pub(crate) fn switch_to(&mut self, id: u8, on: bool) {
        let now = Instant::now();
        self.now = now;
        self.hover.entry(H::Switch(id)).or_insert_with(|| Tween::new(if on { 0.0 } else { 1.0 }, 0.18, anim::EASE)).go(if on { 1.0 } else { 0.0 }, now);
    }

    pub(crate) fn settings_update(&mut self, m: SMsg) -> Task<Msg> {
        match m {
            SMsg::Path(k, v) => {
                *self.path_mut(k) = v;
                self.save_settings();
                if k == 1 {
                    return self.relink();
                }
            }
            SMsg::Pick(k) => {
                let cur = self.path_mut(k).clone();
                return Task::perform(
                    blocking(move || {
                        let start = std::path::Path::new(&cur);
                        let dir = if k == 2 { Some(start) } else { start.parent() };
                        let mut d = rfd::FileDialog::new();
                        if let Some(dir) = dir.filter(|d| d.is_dir()) {
                            d = d.set_directory(dir);
                        }
                        let got = if k == 2 { d.pick_folder() } else { d.add_filter(if k == 0 { "HLAE" } else { "CS2" }, &["exe"]).pick_file() };
                        got.map(|p| p.to_string_lossy().into_owned())
                    }),
                    move |p| Msg::Settings(SMsg::Picked(k, p)),
                );
            }
            SMsg::Picked(k, Some(p)) => return self.settings_update(SMsg::Path(k, p)),
            SMsg::Picked(_, None) => {}
            SMsg::ResetPaths => return Task::perform(blocking(settings::default_paths), |p| Msg::Settings(SMsg::DefaultPaths(Box::new(p)))),
            SMsg::DefaultPaths(p) => {
                self.settings.paths = *p;
                self.save_settings();
                return self.relink();
            }
            SMsg::Aspect(a) => {
                let v = &mut self.settings.video_default;
                v.aspect = a.into();
                // the previous aspect's resolution isn't among the new ones, take the first that fits
                if !RESOLUTIONS.iter().any(|r| r.1 == a && r.0 == v.res_id) {
                    v.res_id = RESOLUTIONS.iter().find(|r| r.1 == a).map(|r| r.0.to_string()).unwrap_or_default();
                }
                self.save_settings();
            }
            SMsg::Res(id) => {
                self.settings.video_default.res_id = id.into();
                self.save_settings();
            }
            SMsg::Stretch(on) => {
                self.settings.video_default.stretch = on;
                self.switch_to(0, on);
                self.save_settings();
            }
            SMsg::StartKey(k) => {
                self.settings.start_key = k.into();
                self.save_settings();
            }
            SMsg::FaceitKey(k) => {
                self.settings.faceit_key = k.trim().to_string();
                self.save_settings();
            }
            SMsg::LobbyMem(on) => {
                self.settings.lobby_mem = on;
                self.switch_to(1, on);
                self.save_settings();
                return self.lobby_sync();
            }
            SMsg::Lang(l) => {
                self.settings.lang = l.into();
                clipforge_core::i18n::set(clipforge_core::i18n::resolve(l));
                self.save_settings();
                // weekday labels are baked into the home view, rebuild it in the new language
                self.view = crate::home::View::new(&self.home.history);
            }
            SMsg::SysCheck => {
                self.sys_info = None;
                self.sys_busy = true;
                let out = self.settings.paths.out.clone();
                return Task::perform(blocking(move || system::info(&out)), |i| Msg::Settings(SMsg::SysInfo(Box::new(i))));
            }
            SMsg::Diag => {
                self.diag_busy = true;
                self.diag_note = None;
                let s = self.settings.clone();
                return Task::perform(blocking(move || clipforge_core::diag::save(&s).map(|p| p.to_string_lossy().into_owned())), |r| Msg::Settings(SMsg::DiagDone(r)));
            }
            SMsg::DiagDone(r) => {
                self.diag_busy = false;
                if let Ok(p) = &r {
                    crate::render_view::reveal(p);
                }
                self.diag_note = Some(r);
            }
            SMsg::GameBuild(b) => {
                if let Some((b, true)) = b {
                    crate::toast::note("game-build", &t!("CS2 updated to {v}", v = b.patch), &t!("Skin catalog and lobby data refreshed"), "home");
                }
            }
            SMsg::SysInfo(i) => {
                self.sys_busy = false;
                self.sys_info = Some(*i);
            }
            SMsg::Linked(l) => self.link = l,
            SMsg::Gpu(g) => {
                self.settings.gpu = g.into();
                self.save_settings();
            }
            SMsg::Restart => {
                if let Ok(exe) = std::env::current_exe() {
                    let mut c = std::process::Command::new(exe);
                    // the new window picks the backend from the settings, not from this process
                    c.arg("--restarted").env_remove("WGPU_BACKEND").env_remove("ICED_BACKEND");
                    if c.spawn().is_ok() {
                        return iced::exit();
                    }
                }
            }
            SMsg::Renders(n) => {
                self.rc.online = Some(n.is_some());
                if let Some(n) = n {
                    self.rc.global = n;
                }
            }
            m @ (SMsg::Scrolled | SMsg::Go(_) | SMsg::Measured(_)) => return self.subnav_update(m),
        }
        Task::none()
    }

    // ---------- view ----------

    pub(crate) fn settings_page(&self) -> Element<'_, Msg> {
        let s = &self.settings;
        let v = &s.video_default;
        let res_label = RESOLUTIONS.iter().find(|r| r.0 == v.res_id).map(|r| r.2).unwrap_or("");
        let stretch = if v.aspect == "4:3" && v.stretch { t!(" · stretched") } else { "" };
        let key_label = START_KEYS.iter().find(|k| k.0 == s.start_key).map(|k| k.1).unwrap_or("?");

        let page = column![
            self.rise(self.paths_card(), self.enter(0.0)),
            self.rise(
                crate::equal::equal(
                    vec![self.section(1, format!("{} · {res_label}{stretch}", v.aspect), self.video_body()), self.section(2, t!("key {key_label}", key_label), self.key_body())],
                    18.0
                ),
                self.enter(0.05)
            ),
            self.rise(
                crate::equal::equal(
                    vec![
                        self.section(3, if s.faceit_key.is_empty() { t!("optional").into() } else { t!("key set").into() }, self.faceit_body()),
                        self.section(4, self.lang_label().into(), self.lang_body()),
                    ],
                    18.0
                )
                .weights(&[2.0, 1.0]),
                self.enter(0.1)
            ),
            self.rise(self.section(5, self.gpu_label(&s.gpu).into(), self.gpu_body()), self.enter(0.12)),
            self.rise(
                crate::equal::equal(vec![self.section(6, t!("before every render").into(), self.sys_body()), self.section(7, "FragLight".into(), self.about_body())], 18.0),
                self.enter(0.14)
            ),
            self.rise(self.section(8, if self.rc.online == Some(false) { t!("offline").into() } else { "abacus".into() }, self.counter_body()), self.enter(0.16)),
        ]
        .spacing(18)
        .max_width(1260);
        container(page).padding(Padding { top: 48.0, bottom: 40.0, left: 40.0, right: 40.0 }).center_x(Length::Fill).into()
    }

    fn paths_card(&self) -> Element<'_, Msg> {
        let p = &self.settings.paths;
        let vals = [&p.hlae, &p.cs2, &p.out];
        let mut body = column![].spacing(14);
        for (k, val) in vals.into_iter().enumerate() {
            let k = k as u8;
        // whether the file exists (for the folder: whether it exists or can be created)
            let ok = if k == 2 { !val.trim().is_empty() } else { settings::exists(val) };
            let state: Element<Msg> = if k == 2 {
                Space::new().into()
            } else if ok {
                text(t!("found")).font(MONO).size(11).color(col(TEAL)).into()
            } else {
                text(t!("no file")).font(MONO).size(11).color(col(RED)).into()
            };
            body = body.push(
                column![
                    row![text(clipforge_core::i18n::tr(PATH_LABELS[k as usize])).font(MONO).size(11.5).color(col(DIM)), space::horizontal(), state].align_y(iced::Alignment::Center),
                    row![input("", val, move |v| Msg::Settings(SMsg::Path(k, v))), self.chip_btn(H::Set(10 + k as u16), t!("Browse..."), Msg::Settings(SMsg::Pick(k)))]
                        .spacing(10)
                        .align_y(iced::Alignment::Center),
                ]
                .spacing(6),
            );
        }
        if let Link::Err(e) = &self.link {
            body = body.push(text(e.clone()).font(MONO).size(12).color(col(RED)));
        }
        body = body.push(row![
            help(t!("HLAE records video from CS2; from the cs2.exe path the app finds the game folder and puts the match data config there.")),
            space::horizontal(),
            self.chip_btn(H::Set(2), t!("Setup wizard"), Msg::Setup(crate::setup_view::SuMsg::Open)),
            self.chip_btn(H::Set(1), t!("Reset paths"), Msg::Settings(SMsg::ResetPaths)),
        ]
        .spacing(16)
        .align_y(iced::Alignment::Center));
        self.section(0, "HLAE + CS2".into(), body)
    }

    fn video_body(&self) -> Element<'_, Msg> {
        let v = &self.settings.video_default;
        let ratios = row(RATIOS.iter().enumerate().map(|(i, r)| self.pill(H::Set(20 + i as u16), r, v.aspect == *r, Msg::Settings(SMsg::Aspect(r))))).spacing(8);
        let presets = row(RESOLUTIONS.iter().enumerate().filter(|(_, r)| r.1 == v.aspect).map(|(i, r)| {
            self.preset(H::Set(30 + i as u16), r.2, format!("{}×{}", r.3, r.4), v.res_id == r.0, Msg::Settings(SMsg::Res(r.0)))
        }))
        .spacing(8);
        let c = column![
            help(t!("Every clip starts with this format after the app launches. You can change it for a single render in the clip settings.")),
            sub(t!("aspect ratio")),
            ratios,
            sub(t!("resolution")),
            column![
                presets,
                self.under(H::Switch(0), v.aspect == "4:3", self.switch(0, v.stretch, t!("Stretch 4:3 to 16:9"), t!("Stretched, like in game, no black bars"), Msg::Settings(SMsg::Stretch(!v.stretch)))),
            ],
        ]
        .spacing(10);
        c.into()
    }

    fn gpu_label(&self, id: &str) -> &'static str {
        GPU.iter().find(|g| g.0 == id).map_or(t!("Auto"), |g| clipforge_core::i18n::tr(g.1))
    }

    fn gpu_body(&self) -> Element<'_, Msg> {
        let cur = self.settings.gpu.as_str();
        let pills = row(GPU.iter().enumerate().map(|(i, (id, label, _))| self.pill(H::Set(80 + i as u16), clipforge_core::i18n::tr(label), cur == *id, Msg::Settings(SMsg::Gpu(id))))).spacing(8);
        let about = GPU.iter().find(|g| g.0 == cur).map_or("", |g| clipforge_core::i18n::tr(g.2));
        let mut c = column![
            help(t!("How FragLight draws its own window. Recording and rendering clips don't depend on it. If the window flickers, goes black or lags, try another option.")),
            pills,
            text(about).size(13).color(col(TEXT)),
        ]
        .spacing(12);
        let pending = self.settings.gpu != self.gpu_started;
        let restart = row![
            text(t!("Applies after a restart. If the app doesn't start with it, it goes back to Auto on its own.")).font(MONO).size(11).color(col(DIM)).width(Length::Fill),
            self.chip_btn(H::Set(3), t!("Restart now"), Msg::Settings(SMsg::Restart)),
        ]
        .spacing(16)
        .align_y(iced::Alignment::Center);
        c = c.push(self.under(H::Switch(240), pending, restart));
        c.into()
    }

    fn lang_label(&self) -> &'static str {
        match self.settings.lang.as_str() {
            "en" => "English",
            "ru" => "Русский",
            _ => t!("as in Windows"),
        }
    }

    fn lang_body(&self) -> Element<'_, Msg> {
        // language names stay in their own language so you can find yours whatever is selected
        let opts: [(&'static str, &'static str); 3] = [("auto", t!("System")), ("en", "English"), ("ru", "Русский")];
        let cur = self.settings.lang.as_str();
        let pills = row(opts.into_iter().enumerate().map(|(i, (id, label))| self.pill(H::Set(70 + i as u16), label, cur == id, Msg::Settings(SMsg::Lang(id))))).spacing(8);
        column![help(t!("\"System\" follows the Windows display language.")), pills].spacing(12).into()
    }

    fn key_body(&self) -> Element<'_, Msg> {
        let k = &self.settings.start_key;
        let mut rows = column![].spacing(8);
        for (ri, chunk) in START_KEYS.chunks(4).enumerate() {
            rows = rows.push(row(chunk.iter().enumerate().map(|(i, (id, l))| self.pill(H::Set(50 + (ri * 4 + i) as u16), l, k == id, Msg::Settings(SMsg::StartKey(id))))).spacing(8));
        }
        column![
            help(t!("Once the render starts the game opens the demo, and nothing is recorded until you press this key, so you can finish watching the demo in peace. The key hint over the game doesn't end up in the recording.")),
            rows,
            text(t!("pick a key that isn't bound to anything in CS2, otherwise its action fires along with the recording")).font(MONO).size(11).color(col(DIM)),
        ]
        .spacing(12)
        .into()
    }

    fn faceit_body(&self) -> Element<'_, Msg> {
        let s = &self.settings;
        column![
            help(t!("The demo itself has no FACEIT levels, only FACEIT gives them out with an API key. The key is free: developers.faceit.com → App Studio → create an app → API Keys → Server side. The key is stored only on this PC.")),
            text(t!("FACEIT Data API key, for player levels and elo")).font(MONO).size(11.5).color(col(DIM)),
            input("xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx", &s.faceit_key, |v| Msg::Settings(SMsg::FaceitKey(v))),
            self.switch(
                1,
                s.lobby_mem,
                t!("Match players in MM and Premier (experimental)"),
                t!("reads player names and SteamIDs from CS2 memory. VAC ban risk: Valve may treat this as a cheat. Use at your own risk"),
                Msg::Settings(SMsg::LobbyMem(!s.lobby_mem)),
            ),
        ]
        .spacing(10)
        .into()
    }

    fn sys_body(&self) -> Element<'_, Msg> {
        let mut c = column![help(t!("Before rendering, FragLight checks disk space, the game and HLAE paths, the GPU driver and laptop power on its own. Here you can see a summary in advance."))].spacing(12);
        if let Some(i) = &self.sys_info {
            let mut rows = column![];
            for g in &i.gpus {
            let vram = g.vram.map(|b| t!(" · {gb} GB", gb = format!("{:.0}", b as f64 / 1024f64.powi(3)))).unwrap_or_default();
            rows = rows.push(fact(g.name.clone(), if g.date.is_empty() { t!("no driver found").into() } else { t!("driver from {date}{vram}", date = g.date, vram) }));
            }
            rows = rows.push(fact(t!("free in the highlights folder").into(), i.free_gb.map_or("—".into(), |g| t!("{g} GB", g))));
            rows = rows.push(fact(t!("power").into(), if i.battery { t!("battery").into() } else { t!("plugged in").into() }));
            c = c.push(rows);
        }
        let label = if self.sys_busy { t!("checking...") } else { t!("Check system") };
        c.push(self.chip_btn(H::Set(2), label, Msg::Settings(SMsg::SysCheck))).into()
    }

    /// Renders by all FragLight users: the number rolls up from zero when the tab opens
    fn counter_body(&self) -> Element<'_, Msg> {
        let value = self.rc.global.max(self.rc.mine as u64);
        let p = anim::progress(self.shown, self.now, 0.15, 1.0, anim::OUT);
        let shown = (value as f64 * p as f64).round() as u64;
        let digits = shown.to_string();
        // thin spaces between thousands: 12 345
        let mut grouped = String::new();
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                grouped.push('\u{2009}');
            }
            grouped.push(ch);
        }
        column![
            row![
                column![
                    text(t!("clips rendered")).font(MONO).size(12).color(col(DIM)),
                    text(t!("by all FragLight users · yours {n}", n = self.rc.mine)).font(MONO).size(11.5).color(col(DIM)),
                ]
                .spacing(6)
                .width(Length::Fill),
                text(grouped).font(MONO_B).size(40).color(col(ACC)),
            ]
            .spacing(16)
            .align_y(iced::Alignment::Center),
            text(t!("Just for fun: after every finished render FragLight sends one empty request to abacus.jasoncameron.dev, with no file name and nothing from the demo."))
                .font(MONO)
                .size(11)
                .color(col(DIM)),
        ]
        .spacing(12)
        .into()
    }

    fn about_body(&self) -> Element<'_, Msg> {
        column![
            fact(t!("version").into(), t!("{v} · native UI", v = env!("CARGO_PKG_VERSION"))),
            fact(t!("UI").into(), "iced · wgpu".into()),
            fact(t!("recording engine").into(), "HLAE + ffmpeg".into()),
            fact(t!("data").into(), clipforge_core::util::data_dir().to_string_lossy().into_owned()),
            self.update_line(),
            self.diag_line(),
        ]
        .into()
    }

    fn diag_line(&self) -> Element<'_, Msg> {
        let (msg, c) = match &self.diag_note {
            _ if self.diag_busy => (t!("collecting...").to_string(), col(ACC)),
            Some(Ok(p)) => (t!("saved: {p}", p = p.clone()), col(TEXT)),
            Some(Err(e)) => (e.clone(), col(RED)),
            None => (t!("a text file with versions, paths, GPU and the latest crash info, no keys").to_string(), col(DIM)),
        };
        row![text(msg).font(MONO).size(11.5).color(c).width(Length::Fill), self.chip_btn(H::Set(4), t!("Save diagnostics"), Msg::Settings(SMsg::Diag))]
            .spacing(16)
            .align_y(iced::Alignment::Center)
            .padding(iced::Padding { top: 10.0, ..iced::Padding::ZERO })
            .into()
    }

    // ---------- controls ----------

    /// Toggle button from a group (aspect ratios, keys)
    pub(crate) fn pill<'a>(&self, id: H, label: &'a str, on: bool, msg: Msg) -> Element<'a, Msg> {
        let h = if on { 0.0 } else { self.hv(id) };
        let sl = self.sel(id, on);
        let fg = mix(mix(col(DIM), col(TEXT), h), col(ACC), sl);
        let b = container(text(label).font(MONO_B).size(12.5).color(fg)).padding([7, 14]).style(move |_| container::Style {
            background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(0xa596ff, 0.1), sl))),
            border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(0xa596ff, 0.7), sl), width: 1.0, radius: 9.0.into() },
            shadow: sh(Shadow { color: mix(Color::TRANSPARENT, ca(0x7c6cff, 0.25), sl), offset: Vector::ZERO, blur_radius: 12.0 }),
            ..Default::default()
        });
        hoverable(b, id, msg)
    }

    /// Resolution: big label, small size
    pub(crate) fn preset<'a>(&self, id: H, label: &'a str, size: String, on: bool, msg: Msg) -> Element<'a, Msg> {
        let h = if on { 0.0 } else { self.hv(id) };
        let sl = self.sel(id, on);
        let fg = mix(mix(col(TEXT), Color::WHITE, h), col(ACC), sl);
        let b = container(column![text(label).font(MONO_B).size(16).color(fg), text(size).font(MONO).size(10.5).color(col(DIM))].spacing(2).align_x(iced::Alignment::Center))
            .padding([9, 12])
            .width(Length::Fill)
            .center_x(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(0xa596ff, 0.1), sl))),
                border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(0xa596ff, 0.7), sl), width: 1.0, radius: 10.0.into() },
                ..Default::default()
            });
        hoverable(b, id, msg)
    }

    /// Plain bordered button
    pub(crate) fn chip_btn<'a>(&self, id: H, label: &'a str, msg: Msg) -> Element<'a, Msg> {
        let h = self.hv(id);
        let b = container(text(label).font(UI_M).size(12.5).color(mix(col(TEXT), Color::WHITE, h))).padding([7, 14]).style(move |_| container::Style {
            background: Some(Background::Color(white(0.03 + 0.04 * h))),
            border: Border { color: mix(col(LINE_HI), ca(ACC, 0.6), h), width: 1.0, radius: 9.0.into() },
            ..Default::default()
        });
        hoverable(b, id, msg)
    }

    /// Toggle switch: a track with a knob that slides smoothly
    pub(crate) fn switch<'a>(&self, id: u8, on: bool, label: &'a str, hint: &'a str, msg: Msg) -> Element<'a, Msg> {
        self.switch_live(id, on, label, hint, 1.0, None, msg)
    }

    /// `live` 0: the switch does nothing right now, so it is grey and off, and `instead` stands next to it
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn switch_live<'a>(&self, id: u8, on: bool, label: &'a str, hint: &'a str, live: f32, instead: Option<Element<'a, Msg>>, msg: Msg) -> Element<'a, Msg> {
        let t = live * self.hover.get(&H::Switch(id)).map_or(if on { 1.0 } else { 0.0 }, |tw| tw.value(self.now));
        let hid = H::Set(100 + id as u16);
        let h = self.hv(hid) * live;
        let dull = 0.4 + 0.6 * live;
        let knob_c = fade(mix(col(DIM), col(TEAL), t), dull);
        let knob = container(Space::new()).width(12).height(12).style(move |_| container::Style {
            background: Some(Background::Color(knob_c)),
            border: Border { radius: 6.0.into(), ..Default::default() },
            shadow: sh(Shadow { color: fade(col(TEAL), 0.8 * t), offset: Vector::ZERO, blur_radius: 8.0 }),
            ..Default::default()
        });
        let track = container(row![Space::new().width(22.0 * t), knob]).padding(3).width(42).style(move |_| container::Style {
            border: Border { color: fade(mix(mix(col(LINE_HI), col(0x50505c), h), col(TEAL), t), dull), width: 1.0, radius: 10.0.into() },
            background: Some(Background::Color(fade(col(TEAL), 0.08 * t))),
            ..Default::default()
        });
        let body = row![
            column![text(label).font(UI_M).size(14).color(fade(col(TEXT), dull)), text(hint).size(12.5).color(col(DIM))].spacing(3).width(Length::Fill),
            instead,
            track,
        ]
        .spacing(16)
        .align_y(iced::Alignment::Center)
        .padding([8, 0]);
        if live > 0.5 { hoverable(body, hid, msg) } else { body.into() }
    }
}

fn hoverable<'a>(e: impl Into<Element<'a, Msg>>, id: H, msg: Msg) -> Element<'a, Msg> {
    mouse_area(e).on_press(msg).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into()
}

pub(crate) fn input<'a>(placeholder: &str, value: &str, on: impl Fn(String) -> Msg + 'a) -> Element<'a, Msg> {
    text_input(placeholder, value).on_input(on).font(MONO).size(13).padding([9, 12]).style(|_, st| {
        let focus = matches!(st, text_input::Status::Focused { .. });
        let hover = matches!(st, text_input::Status::Hovered | text_input::Status::Focused { is_hovered: true });
        text_input::Style {
            background: Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.25)),
            border: Border { color: if focus { ca(0xa596ff, 0.7) } else if hover { col(0x3a3a46) } else { col(LINE_HI) }, width: 1.0, radius: 9.0.into() },
            icon: col(DIM),
            placeholder: fade(col(DIM), 0.5),
            value: col(TEXT),
            selection: ca(0xa596ff, 0.35),
        }
    })
    .into()
}

fn help<'a>(t: &'a str) -> Element<'a, Msg> {
    text(t).size(13).color(col(DIM)).into()
}

fn sub<'a>(t: &'a str) -> Element<'a, Msg> {
    text(t.to_uppercase()).font(MONO).size(10.5).color(col(DIM)).into()
}

fn fact<'a>(k: String, v: String) -> Element<'a, Msg> {
    let line = container(Space::new()).width(Length::Fill).height(1).style(|_| container::Style { background: Some(Background::Color(col(LINE))), ..Default::default() });
    column![
        container(row![text(k).font(MONO).size(12).color(col(DIM)), space::horizontal(), text(v).font(MONO).size(12).color(col(TEXT))].spacing(12)).padding([9, 0]),
        line,
    ]
    .into()
}

/// The render counter card: renders by everyone (last known) and on this PC
pub struct RenderCount {
    pub global: u64,
    pub mine: u32,
    /// None while asking, false when the counter service didn't answer
    pub online: Option<bool>,
}

impl Default for RenderCount {
    fn default() -> Self {
        Self { global: clipforge_core::badges::global_renders_cached(), mine: clipforge_core::badges::render_count(), online: None }
    }
}

// ---------- section menu ----------
// Under the Settings tab in the sidebar: one item per card. A click scrolls smoothly to the card and
// flashes its border; while scrolling, the track fills up to the current section and the passed ones get a dot.

pub(crate) const SECTIONS: [&str; 9] = ["Paths", "Default video", "Recording hotkey", "FACEIT", "Language", "Graphics", "System check", "About", "Counter"];
const SEC_IDS: [&str; 9] = ["set-sec-0", "set-sec-1", "set-sec-2", "set-sec-3", "set-sec-4", "set-sec-5", "set-sec-6", "set-sec-7", "set-sec-8"];
const ITEM_H: f32 = 30.0;
const ITEM_GAP: f32 = 1.0;
const NAV_PAD: f32 = 4.0;
/// track position inside the menu and the text indent after it
const TRACK_X: f32 = 21.0;
const TEXT_X: f32 = 33.0;
/// a section counts as reached when its top is this close to the top of the view
const MARGIN: f32 = 28.0;

pub(crate) struct SubNav {
    tops: Vec<f32>,
    y: f32,
    max: f32,
    on: usize,
    /// section number as a fraction: 2.4 is between the second and third
    fill: Tween,
    dots: [Tween; 9],
    scroll: Option<Tween>,
    /// the last offset this menu scrolled to; anything else came from the user
    set_y: f32,
    /// after a click the picked item stays lit until the user scrolls
    lock: bool,
    go: Option<usize>,
    flash: Option<(usize, Instant)>,
}

impl Default for SubNav {
    fn default() -> Self {
        Self {
            tops: Vec::new(),
            y: 0.0,
            max: 0.0,
            on: 0,
            fill: Tween::new(0.0, 0.18, anim::OUT),
            dots: std::array::from_fn(|k| Tween::new(if k == 0 { 2.0 } else { 0.0 }, 0.3, anim::OUT)),
            scroll: None,
            set_y: 0.0,
            lock: false,
            go: None,
            flash: None,
        }
    }
}

impl SubNav {
    pub(crate) fn busy(&self, now: Instant) -> bool {
        self.fill.busy(now)
            || self.dots.iter().any(|d| d.busy(now))
            || self.scroll.is_some()
            || self.flash.is_some_and(|(_, at)| anim::secs(at, now) < 1.5)
    }

    fn set_on(&mut self, k: usize, now: Instant) {
        self.on = k;
        for (i, d) in self.dots.iter_mut().enumerate() {
            d.go(if i == k { 2.0 } else if i < k { 1.0 } else { 0.0 }, now);
        }
    }

    /// Scroll offset at which each section begins. The last ones can't reach the top and all stop at
    /// the end of the page, cards in one row start together: such points are spread evenly so every
    /// item gets its own stretch of scrolling.
    fn starts(&self) -> Vec<f32> {
        // when the last section can't reach the top, positions are scaled so it lands on the end of the page:
        // otherwise every section below the fold shares the last few pixels and one wheel step skips them all
        let max = self.max.max(0.0);
        let last = self.tops.iter().copied().fold(0.0, f32::max) - MARGIN;
        let r = if last > max && last > 0.0 { max / last } else { 1.0 };
        let mut s: Vec<f32> = self.tops.iter().map(|t| ((t - MARGIN) * r).clamp(0.0, max)).collect();
        for i in 1..s.len() {
            s[i] = s[i].max(s[i - 1]);
        }
        let mut a = 0;
        while a < s.len() {
            let mut b = a;
            while b + 1 < s.len() && s[b + 1] == s[a] {
                b += 1;
            }
            let n = (b - a + 1) as f32;
            if n > 1.0 {
                if b + 1 < s.len() {
                    let step = (s[b + 1] - s[a]) / n;
                    for m in 0..=(b - a) {
                        s[a + m] += step * m as f32;
                    }
                } else {
                    let prev = if a > 0 { s[a - 1] } else { 0.0 };
                    let v = s[a];
                    for m in 0..=(b - a) {
                        s[a + m] = prev + (v - prev) * (m as f32 + 1.0) / n;
                    }
                }
            }
            a = b + 1;
        }
        s
    }

    /// Fractional section number for the current offset
    fn place(&self) -> f32 {
        let s = self.starts();
        let mut f = 0.0;
        for k in 0..s.len().saturating_sub(1) {
            if self.y >= s[k + 1] {
                f = (k + 1) as f32;
            } else if self.y > s[k] {
                f = k as f32 + (self.y - s[k]) / (s[k + 1] - s[k]).max(1.0);
                break;
            } else {
                break;
            }
        }
        f
    }
}

/// Where the sections are and how far the page is scrolled
#[derive(Debug, Clone, Default)]
pub struct Measured {
    tops: Vec<(usize, f32)>,
    origin: f32,
    y: f32,
    max: f32,
}

struct Measure(Measured);

impl Operation<Measured> for Measure {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Measured>)) {
        operate(self);
    }
    fn scrollable(&mut self, id: Option<&widget::Id>, bounds: Rectangle, content: Rectangle, translation: Vector, _: &mut dyn operation::Scrollable) {
        if id == Some(&widget::Id::new(crate::SCROLL_ID)) {
            self.0.origin = content.y;
            self.0.y = translation.y;
            self.0.max = (content.height - bounds.height).max(0.0);
        }
    }
    fn container(&mut self, id: Option<&widget::Id>, bounds: Rectangle) {
        if let Some(k) = id.and_then(|id| SEC_IDS.iter().position(|s| *id == widget::Id::new(s))) {
            self.0.tops.push((k, bounds.y));
        }
    }
    fn finish(&self) -> operation::Outcome<Measured> {
        operation::Outcome::Some(self.0.clone())
    }
}

fn measure() -> Task<Msg> {
    iced::advanced::widget::operate(Measure(Measured::default())).map(|m| Msg::Settings(SMsg::Measured(Box::new(m))))
}

impl App {
    /// Settings tab opened: the menu starts from the first section
    pub(crate) fn subnav_reset(&mut self) -> Task<Msg> {
        self.sn = SubNav::default();
        self.rc.mine = clipforge_core::badges::render_count();
        let fetch = Task::perform(blocking(clipforge_core::badges::global_renders), |n| Msg::Settings(SMsg::Renders(n)));
        Task::batch([measure(), fetch])
    }

    pub(crate) fn subnav_update(&mut self, m: SMsg) -> Task<Msg> {
        let now = self.now;
        match m {
            SMsg::Scrolled => return measure(),
            SMsg::Go(k) => {
                self.sn.go = Some(k);
                self.sn.flash = Some((k, now));
                self.sn.lock = true;
                self.sn.set_on(k, now);
                self.sn.fill.go(k as f32, now);
                return measure();
            }
            SMsg::Measured(r) => {
                let sn = &mut self.sn;
                let mut tops = vec![0.0; SEC_IDS.len()];
                for (k, y) in r.tops {
                    tops[k] = y - r.origin;
                }
                sn.tops = tops;
                sn.y = r.y;
                sn.max = r.max;
                if let Some(k) = sn.go.take() {
                    let to = (sn.tops[k] - MARGIN).clamp(0.0, sn.max);
                    let mut tw = Tween::new(sn.y, 0.55, anim::INK);
                    tw.go(to, now);
                    sn.set_y = sn.y;
                    sn.scroll = Some(tw);
                    return Task::none();
                }
                if sn.scroll.is_some() {
                    // the wheel during the smooth scroll takes over
                    if (sn.y - sn.set_y).abs() > 2.0 {
                        sn.scroll = None;
                        sn.lock = false;
                    } else {
                        return Task::none();
                    }
                }
                if sn.lock && (sn.y - sn.set_y).abs() < 1.5 {
                    return Task::none();
                }
                sn.lock = false;
                let f = sn.place();
                sn.fill.go(f, now);
                let k = (f.round() as usize).min(SEC_IDS.len() - 1);
                if k != sn.on {
                    sn.set_on(k, now);
                }
            }
            _ => {}
        }
        Task::none()
    }

    /// Smooth scroll step, every frame while it runs
    pub(crate) fn subnav_frame(&mut self) -> Task<Msg> {
        let now = self.now;
        let Some(tw) = self.sn.scroll else { return Task::none() };
        let y = tw.value(now);
        if !tw.busy(now) {
            self.sn.scroll = None;
        }
        self.sn.set_y = y;
        iced::widget::operation::scroll_to(crate::SCROLL_ID, iced::widget::scrollable::AbsoluteOffset { x: None, y: Some(y) })
    }

    pub(crate) fn subnav_busy(&self) -> bool {
        self.tab == crate::tab::SETTINGS && self.sn.busy(self.now)
    }

    /// Card border flash after a jump from the menu: holds, then fades out
    pub(crate) fn sec_glow(&self, k: usize) -> f32 {
        let Some((i, at)) = self.sn.flash else { return 0.0 };
        if i != k {
            return 0.0;
        }
        let t = (anim::secs(at, self.now) - 0.25) / 1.2;
        if !(0.0..=1.0).contains(&t) {
            0.0
        } else if t < 0.3 {
            1.0
        } else {
            1.0 - anim::OUT.at((t - 0.3) / 0.7)
        }
    }

    /// A settings card wrapped so the menu can find it
    pub(crate) fn section<'a>(&self, k: usize, meta: String, body: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
        self.card_glow(clipforge_core::i18n::tr(SECTIONS[k]), meta, body, Length::Fill, self.sec_glow(k), SEC_IDS[k])
    }

    pub(crate) fn settings_subnav(&self) -> Element<'_, Msg> {
        let n = SECTIONS.len();
        let appear: Vec<f32> = (0..n).map(|k| anim::progress(self.shown, self.now, k as f32 * 0.028, 0.32, anim::OUT)).collect();
        let lv: Vec<f32> = self.sn.dots.iter().map(|d| d.value(self.now)).collect();
        let items = column((0..n).map(|k| {
            let id = H::Set(400 + k as u16);
            let h = self.hv(id);
            let (l, a) = (lv[k], appear[k]);
            let past = mix(col(DIM), col(TEXT), 0.3);
            let base = if l <= 1.0 { mix(col(DIM), past, l) } else { mix(past, col(TEXT), l - 1.0) };
            let on = (l - 1.0).max(0.0);
            let fg = fade(mix(base, col(TEXT), h), a);
            let label = text(clipforge_core::i18n::tr(SECTIONS[k])).font(UI).size(13).color(fg).wrapping(text::Wrapping::None);
            let body = container(label)
                .padding(Padding { left: 10.0, right: 10.0, ..Padding::ZERO })
                .width(Length::Fill)
                .height(ITEM_H)
                .align_y(iced::Alignment::Center)
                .clip(true)
                .style(move |_| container::Style {
                    background: Some(Background::Color(fade(mix(white(0.035 * h), ca(ACC, 0.09), on), a))),
                    border: Border { radius: 8.0.into(), ..Default::default() },
                    ..Default::default()
                });
            crate::shift::shift(hoverable(body, id, Msg::Settings(SMsg::Go(k))), Vector::new(-6.0 * (1.0 - a), 0.0)).into()
        }))
        .spacing(ITEM_GAP)
        .padding(Padding { top: NAV_PAD, bottom: NAV_PAD, left: TEXT_X, right: 0.0 });
        let track = Track { fill: self.sn.fill.value(self.now), levels: lv, appear };
        let h = NAV_PAD * 2.0 + n as f32 * ITEM_H + (n - 1) as f32 * ITEM_GAP;
        container(iced::widget::stack![canvas(track).width(Length::Fill).height(Length::Fill), items].height(h))
            .padding(Padding { top: 2.0, bottom: 4.0, left: 14.0, right: 14.0 })
            .into()
    }
}

/// Track on the left of the menu: a dim line, the filled part up to the current section and a dot per item
struct Track {
    fill: f32,
    levels: Vec<f32>,
    appear: Vec<f32>,
}

impl canvas::Program<Msg> for Track {
    type State = ();
    fn draw(&self, _: &(), r: &iced::Renderer, _: &iced::Theme, b: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let mut f = canvas::Frame::new(r, b.size());
        let acc = col(ACC);
        let a0 = self.appear.first().copied().unwrap_or(1.0);
        let mid = |k: f32| NAV_PAD + k * (ITEM_H + ITEM_GAP) + ITEM_H / 2.0;
        let line = |f: &mut canvas::Frame, y: f32, h: f32, w: f32, c: Color| {
            f.fill(&canvas::Path::rounded_rectangle(Point::new(TRACK_X - w / 2.0, y), Size::new(w, h), (w / 2.0).into()), c);
        };
        line(&mut f, 0.0, b.height, 2.0, white(0.07 * a0));
        let fy = mid(self.fill.clamp(0.0, (self.levels.len() - 1) as f32));
        for i in 1..=4 {
            let w = 2.0 + i as f32 * 2.5;
            line(&mut f, 0.0, fy, w, fade(acc, 0.06 * a0));
        }
        let g = canvas::gradient::Linear::new(Point::new(0.0, 0.0), Point::new(0.0, fy.max(1.0))).add_stop(0.0, fade(acc, 0.25 * a0)).add_stop(1.0, fade(acc, a0));
        f.fill(&canvas::Path::rounded_rectangle(Point::new(TRACK_X - 1.0, 0.0), Size::new(2.0, fy), 1.0.into()), g);
        for (k, (&l, &a)) in self.levels.iter().zip(&self.appear).enumerate() {
            let c = Point::new(TRACK_X, mid(k as f32));
            let past = l.min(1.0);
            let on = (l - 1.0).max(0.0);
            let scale = if l <= 1.0 { 0.55 + 0.15 * l } else { 0.7 + 0.45 * on };
            let rad = 3.5 * scale;
            if on > 0.0 {
                for i in 1..=4 {
                    f.fill(&canvas::Path::circle(c, rad + i as f32 * 2.0), fade(acc, 0.08 * on * a));
                }
                f.fill(&canvas::Path::circle(c, rad + 3.0), fade(acc, 0.18 * on * a));
            }
            let dark = col(0x121218);
            let fill = if l <= 1.0 { mix(dark, fade(acc, 0.7), past) } else { mix(fade(acc, 0.7), acc, on) };
            let dot = canvas::Path::circle(c, rad);
            f.fill(&dot, fade(fill, a));
            f.stroke(&dot, canvas::Stroke::default().with_color(fade(mix(white(0.14), fade(acc, if on > 0.0 { 1.0 } else { 0.0 }), past.max(on)), a)).with_width(1.0));
        }
        vec![f.into_geometry()]
    }
}
