// Profile tab: your own CS2 profile or any player by SteamID, Steam/FACEIT link or nickname.
// Header (avatar, bans, FACEIT level ring), FACEIT tiles, 30-match form, "Who you are in CS" and time of
// day, recent matches, maps, FACEIT seasons, records and fun facts over 100 matches, and for your own
// profile what clipforge recorded while you played. Steam friends (open or compare) and a two-player compare.
use crate::equal::equal;
use crate::home;
use crate::{App, H, Msg, blocking, ca, card_style, col, fade, mix, sh, white};
use crate::{ACC, DIM, HEAD, INK_DARK, LINE, LINE_HI, MONO, MONO_B, RED, TEAL, TEXT, UI_B, UI_M, WARN};
use clipforge_core::friends::{self, Friends};
use clipforge_core::profile::{self, FcMap, Game, LEVELS, Player, Records, Season, Summary, level_color};
use clipforge_core::steam_web;
use clipforge_core::util::{Local, open_url};
use iced::widget::canvas::{self, Frame, Geometry, LineDash, Path, Stroke, Text};
use iced::widget::{Space, canvas as cv, column, container, image, mouse_area, row, scrollable, space, stack, text, text_input};
use iced::{Background, Border, Color, Element, Length, Padding, Point, Rectangle, Renderer, Shadow, Size, Task, Theme, Vector, alignment, mouse};
use std::collections::HashMap;
use std::time::{Duration, Instant};

// hover ids: H::Pf(..)
const HV_GO: u32 = 1;
const HV_MINE: u32 = 2;
const HV_STEAM: u32 = 3;
const HV_FACEIT: u32 = 4;
const HV_COPY: u32 = 5;
const HV_SETTINGS: u32 = 6;
const HV_FRIENDS: u32 = 7;
const HV_VS_ME: u32 = 8;
const HV_HIS_FRIENDS: u32 = 9;
const HV_TILE: u32 = 10; // +i
const HV_REC: u32 = 20; // +i
const HV_BACK: u32 = 30;
const HV_SWAP: u32 = 31;
const HV_OPEN_B: u32 = 32;
const HV_FR_CLOSE: u32 = 33;
const HV_FR_GO: u32 = 34;
const HV_FR_RETRY: u32 = 35;
const HV_SEASON: u32 = 40; // +i
const HV_ROW: u32 = 100; // +i
const HV_FR_ROW: u32 = 1000; // + i*2 (+0 profile, +1 compare)


/// Where the loaded player goes
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slot {
    /// to the profile
    Main,
    /// second in the compare
    Vs,
    /// "compare with me": me on the left, the open player on the right
    MeVs,
}

#[derive(Debug, Clone)]
pub enum PMsg {
    Query(String),
    Submit,
    Mine,
    Got(u64, Slot, Result<Box<Player>, String>),
    Img(String, Option<image::Handle>),
    Seasons(String, Result<Vec<Season>, String>),
    Open(String),
    Copy,
    Uncopy,
    // compare
    CompareMe,
    CloseVs,
    Swap,
    OpenB,
    // friends
    FriendsOpen,
    FriendsClose,
    FriendsGot(String, Result<Friends, String>),
    FriendsRetry,
    Levels(Vec<String>, Result<HashMap<String, (u64, u64)>, String>),
    Filter(String),
    FriendOpen(String),
    FriendVs(String),
    FilterVs,
}

/// Loaded player with the FACEIT summary
struct Shown {
    p: Box<Player>,
    sum: Option<Summary>,
}

impl Shown {
    fn new(p: Box<Player>) -> Shown {
        let sum = p.fc.as_ref().map(profile::summarize);
        Shown { p, sum }
    }
}

/// Friends panel
struct FrUi {
    steamid: String,
    own: bool,
    name: String,
    res: Option<Result<Friends, String>>,
    filter: String,
}

#[derive(Default)]
pub struct PfUi {
    query: String,
    main: Option<Shown>,
    rec: Option<Records>,
    vs: Option<Shown>,
    busy: bool,
    err: Option<String>,
    req: u64,
    /// own profile was already requested on the first visit
    started: bool,
    /// images by URL; None while loading or if it failed
    imgs: HashMap<String, Option<image::Handle>>,
    /// FACEIT seasons by FACEIT player id; None while loading
    seasons: HashMap<String, Option<Result<Vec<Season>, String>>>,
    copied: bool,
    fr: Option<FrUi>,
    /// friends' FACEIT levels: (level, elo); None while loading or without FACEIT
    levels: HashMap<String, Option<(u64, u64)>>,
}

fn room(id: &str) -> String {
    format!("https://www.faceit.com/en/cs2/room/{id}")
}

/// How the search input will be understood
fn kind_of(q: &str, has_key: bool) -> &'static str {
    let l = q.to_lowercase();
    if q.len() == 17 && q.starts_with("7656") && q.bytes().all(|c| c.is_ascii_digit()) {
        "SteamID64"
    } else if l.contains("steamcommunity.com") {
        "Steam"
    } else if l.contains("faceit.com") {
        "FACEIT"
    } else if has_key {
        t!("nickname")
    } else {
        t!("Steam name")
    }
}

/// 12345 → «12 345»
fn spaced(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn dd_mm(t: u64) -> String {
    if t == 0 {
        return String::new();
    }
    let l = Local::at(t);
    format!("{:02}.{:02}", l.d, l.mo)
}

fn avatar_of(p: &Player) -> String {
    p.steam.as_ref().map(|s| s.avatar.clone()).filter(|s| !s.is_empty()).or_else(|| p.fc.as_ref().map(|f| f.player.avatar.clone())).unwrap_or_default()
}

fn hov<'a>(e: impl Into<Element<'a, Msg>>, id: u32, msg: Msg) -> Element<'a, Msg> {
    mouse_area(e).on_press(msg).on_enter(Msg::Hover(H::Pf(id), true)).on_exit(Msg::Hover(H::Pf(id), false)).interaction(mouse::Interaction::Pointer).into()
}

/// Horizontal bar 0..1; from_right grows right to left
fn bar<'a>(k: f32, c: Color, from_right: bool) -> Element<'a, Msg> {
    let k = k.clamp(0.0, 1.0);
    let on = (k * 1000.0).round() as u16;
    let fill = (on > 0).then(|| {
        container(Space::new()).width(Length::FillPortion(on)).height(6).style(move |_| container::Style {
            background: Some(Background::Color(c)),
            border: Border { radius: 3.0.into(), ..Default::default() },
            ..Default::default()
        })
    });
    let rest = (on < 1000).then(|| Space::new().width(Length::FillPortion(1000 - on)));
    let r = if from_right { row![].push(rest).push(fill) } else { row![].push(fill).push(rest) };
    container(r).width(Length::Fill).height(6).style(|_| container::Style {
        background: Some(Background::Color(white(0.06))),
        border: Border { radius: 3.0.into(), ..Default::default() },
        ..Default::default()
    })
    .into()
}

fn hbar<'a>(k: f32, c: Color) -> Element<'a, Msg> {
    bar(k, c, false)
}

/// Header chip; dot is a colored dot on the left
fn tag<'a>(label: String, c: Color, dot: bool) -> Element<'a, Msg> {
    let mut r = row![].spacing(7).align_y(iced::Alignment::Center);
    if dot {
        r = r.push(container(Space::new()).width(7).height(7).style(move |_| container::Style {
            background: Some(Background::Color(c)),
            border: Border { radius: 4.0.into(), ..Default::default() },
            shadow: sh(Shadow { color: c, offset: Vector::ZERO, blur_radius: 6.0 }),
            ..Default::default()
        }));
    }
    let fg = if dot { mix(col(TEXT), c, 0.25) } else { col(DIM) };
    r = r.push(text(label).font(MONO).size(11.5).color(fg));
    container(r)
        .padding([4, 10])
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.3))),
            border: Border { color: col(LINE_HI), width: 1.0, radius: 999.0.into() },
            ..Default::default()
        })
        .into()
}

fn head<'a>(title: &'a str, meta: String) -> Element<'a, Msg> {
    row![text(title).font(UI_M).size(17).color(Color::WHITE), space::horizontal(), text(meta).font(MONO).size(11).color(col(DIM))]
        .spacing(10)
        .align_y(iced::Alignment::Center)
        .into()
}

fn panel<'a>(body: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
    container(body).padding(Padding { top: 20.0, bottom: 22.0, left: 22.0, right: 22.0 }).width(Length::Fill).style(|_| card_style(1.0, 0.0)).into()
}

fn line<'a>() -> Element<'a, Msg> {
    container(Space::new()).width(Length::Fill).height(1).style(|_| crate::bg(col(LINE))).into()
}

fn input_style(_: &Theme, st: text_input::Status) -> text_input::Style {
    let focus = matches!(st, text_input::Status::Focused { .. });
    let hover = matches!(st, text_input::Status::Hovered | text_input::Status::Focused { is_hovered: true });
    text_input::Style {
        background: Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.25)),
        border: Border { color: if focus { ca(0xa596ff, 0.7) } else if hover { col(0x3a3a46) } else { col(LINE_HI) }, width: 1.0, radius: 11.0.into() },
        icon: col(DIM),
        placeholder: fade(col(DIM), 0.5),
        value: col(TEXT),
        selection: ca(0xa596ff, 0.35),
    }
}

/// Grid with n per row, cards in a row share the height
fn grid<'a>(items: Vec<Element<'a, Msg>>, per: usize, gap: f32) -> Element<'a, Msg> {
    let mut g = column![].spacing(gap);
    let mut it = items.into_iter().peekable();
    while it.peek().is_some() {
        let mut chunk: Vec<Element<Msg>> = it.by_ref().take(per).collect();
        while chunk.len() < per {
            chunk.push(Space::new().width(Length::Fill).into());
        }
        g = g.push(equal(chunk, gap));
    }
    g.into()
}

impl App {
    /// Entering the tab: own profile on the first visit
    pub(crate) fn profile_enter(&mut self) -> Task<Msg> {
        let mine = self.my_id();
        if !self.pf.started && !mine.is_empty() && self.pf.query.trim().is_empty() {
            self.pf.started = true;
            return self.pf_load(String::new(), Slot::Main);
        }
        Task::none()
    }

    fn my_id(&self) -> String {
        self.pt.as_ref().map(|p| p.steamid.clone()).unwrap_or_default()
    }

    fn has_key(&self) -> bool {
        self.settings.faceit_key.trim().len() >= 32
    }

    fn pf_load(&mut self, q: String, slot: Slot) -> Task<Msg> {
        let q = if q.trim().is_empty() { self.my_id() } else { q.trim().to_string() };
        if q.is_empty() {
            return Task::none();
        }
        self.pf.req += 1;
        let req = self.pf.req;
        self.pf.busy = true;
        self.pf.err = None;
        let key = self.settings.faceit_key.clone();
        Task::perform(blocking(move || profile::fetch(&q, &key, &clipforge_core::steam::steam_ids()).map(Box::new)), move |r| Msg::Pf(PMsg::Got(req, slot, r)))
    }

    fn pf_img(&mut self, url: &str) -> Task<Msg> {
        if url.is_empty() || self.pf.imgs.contains_key(url) {
            return Task::none();
        }
        self.pf.imgs.insert(url.to_string(), None);
        let (u, key) = (url.to_string(), url.to_string());
        Task::perform(blocking(move || steam_web::image_bytes(&u).map(image::Handle::from_bytes)), move |h| Msg::Pf(PMsg::Img(key.clone(), h)))
    }

    fn img(&self, url: &str) -> Option<image::Handle> {
        self.pf.imgs.get(url).cloned().flatten()
    }

    /// Player images (avatar, cover, maps) and, for a profile, their FACEIT seasons
    fn pf_assets(&mut self, p: &Player, with_seasons: bool) -> Task<Msg> {
        let mut urls = vec![avatar_of(p)];
        if let Some(f) = &p.fc {
            urls.push(f.player.cover.clone());
            urls.extend(f.maps.iter().take(8).map(|m| m.img.clone()));
        }
        let mut tasks: Vec<Task<Msg>> = urls.iter().map(|u| self.pf_img(u)).collect();
        if let Some(f) = p.fc.as_ref().filter(|_| with_seasons) {
            let pid = f.player.id.clone();
            if !pid.is_empty() && !self.pf.seasons.contains_key(&pid) {
                self.pf.seasons.insert(pid.clone(), None);
                let (key, pid2) = (self.settings.faceit_key.clone(), pid.clone());
                tasks.push(Task::perform(blocking(move || profile::seasons(&key, &pid2)), move |r| Msg::Pf(PMsg::Seasons(pid.clone(), r))));
            }
        }
        Task::batch(tasks)
    }

    /// A new player in the profile: records, images, the entrance animation
    fn pf_set_main(&mut self, s: Shown) -> Task<Msg> {
        self.pf.rec = s.p.fc.as_ref().and_then(|f| profile::records(f, home::map_name));
        let p = s.p.clone();
        self.pf.main = Some(s);
        self.pf.copied = false;
        self.shown = self.now;
        self.pf_assets(&p, true)
    }

    pub(crate) fn pf_modal_open(&self) -> bool {
        self.pf.fr.is_some()
    }

    fn pf_friends_load(&mut self) -> Task<Msg> {
        let Some(fr) = &mut self.pf.fr else { return Task::none() };
        fr.res = None;
        let id = fr.steamid.clone();
        let id2 = id.clone();
        Task::perform(blocking(move || friends::list(&id2)), move |r| Msg::Pf(PMsg::FriendsGot(id.clone(), r)))
    }

    pub(crate) fn profile_update(&mut self, m: PMsg) -> Task<Msg> {
        self.now = Instant::now();
        match m {
            PMsg::Query(q) => self.pf.query = q,
            PMsg::Submit => {
                let q = self.pf.query.clone();
                return self.pf_load(q, Slot::Main);
            }
            PMsg::Mine => {
                self.pf.query.clear();
                return self.pf_load(String::new(), Slot::Main);
            }
            PMsg::Got(req, slot, r) => {
                if req != self.pf.req {
                    return Task::none();
                }
                self.pf.busy = false;
                let p = match r {
                    Err(e) => {
                        self.pf.err = Some(e);
                        return Task::none();
                    }
                    Ok(p) => p,
                };
                let mut tasks = Vec::new();
                match slot {
                    Slot::Main => {
                        self.pf.vs = None;
                        tasks.push(self.pf_set_main(Shown::new(p)));
                    }
                    Slot::Vs => {
                        tasks.push(self.pf_assets(&p, false));
                        self.pf.vs = Some(Shown::new(p));
                        self.shown = self.now;
                    }
                    Slot::MeVs => {
                        let other = self.pf.main.take();
                        tasks.push(self.pf_set_main(Shown::new(p)));
                        self.pf.vs = other;
                    }
                }
                // CLIPFORGE_SCROLL=0..1 scrolls the profile after loading (for testing)
                if let Some(y) = std::env::var("CLIPFORGE_SCROLL").ok().and_then(|v| v.parse::<f32>().ok()) {
                    tasks.push(iced::widget::operation::snap_to(crate::SCROLL_ID, iced::widget::scrollable::RelativeOffset { x: 0.0, y }));
                }
                // CLIPFORGE_PF_VS=<SteamID/nickname> compares with that player right away (for testing)
                if slot == Slot::Main {
                    if let Ok(q) = std::env::var("CLIPFORGE_PF_VS") {
                        if self.pf.vs.is_none() && !q.is_empty() {
                            tasks.push(self.pf_load(q, Slot::Vs));
                        }
                    }
                    if std::env::var("CLIPFORGE_PF_FRIENDS").is_ok() {
                        tasks.push(Task::done(Msg::Pf(PMsg::FriendsOpen)));
                    }
                }
                return Task::batch(tasks);
            }
            PMsg::Img(url, h) => {
                self.pf.imgs.insert(url, h);
            }
            PMsg::Seasons(pid, r) => {
                self.pf.seasons.insert(pid, Some(r));
            }
            PMsg::Open(url) => open_url(&url),
            PMsg::Copy => {
                let id = self.pf.main.as_ref().map(|d| d.p.steamid()).unwrap_or_default();
                if id.is_empty() {
                    return Task::none();
                }
                self.pf.copied = true;
                let back = Task::perform(blocking(|| std::thread::sleep(Duration::from_millis(1800))), |_| Msg::Pf(PMsg::Uncopy));
                return Task::batch([iced::clipboard::write(id), back]);
            }
            PMsg::Uncopy => self.pf.copied = false,
            PMsg::CompareMe => return self.pf_load(String::new(), Slot::MeVs),
            PMsg::CloseVs => {
                self.pf.vs = None;
                self.shown = self.now;
            }
            PMsg::Swap => {
                if let (Some(a), Some(b)) = (self.pf.main.take(), self.pf.vs.take()) {
                    self.pf.vs = Some(a);
                    return self.pf_set_main(b);
                }
            }
            PMsg::OpenB => {
                if let Some(b) = self.pf.vs.take() {
                    return self.pf_set_main(b);
                }
            }
            PMsg::FriendsOpen => {
                let Some(d) = &self.pf.main else { return Task::none() };
                // own profile or nobody opened yet: my friends, otherwise the open player's friends
                let sid = d.p.steamid();
                let own = d.p.own || sid.is_empty();
                let steamid = if own { self.my_id() } else { sid };
                if steamid.is_empty() {
                    return Task::none();
                }
                self.pf.fr = Some(FrUi { steamid, own, name: d.p.name(), res: None, filter: String::new() });
                return self.pf_friends_load();
            }
            PMsg::FriendsClose => self.pf.fr = None,
            PMsg::FriendsRetry => return self.pf_friends_load(),
            PMsg::FriendsGot(id, r) => {
                let Some(fr) = self.pf.fr.as_mut().filter(|f| f.steamid == id) else { return Task::none() };
                let list: Vec<(String, String)> = r.as_ref().map(|f| f.list.iter().take(60).map(|x| (x.steamid.clone(), x.avatar.clone())).collect()).unwrap_or_default();
                fr.res = Some(r);
                let mut tasks: Vec<Task<Msg>> = list.iter().map(|(_, a)| self.pf_img(a)).collect();
                // FACEIT levels of the first 60 friends, in batches of 10 at once
                if self.has_key() {
                    let todo: Vec<String> = list.iter().map(|(id, _)| id.clone()).filter(|id| !self.pf.levels.contains_key(id)).collect();
                    for part in todo.chunks(10) {
                        let part = part.to_vec();
                        for id in &part {
                            self.pf.levels.insert(id.clone(), None);
                        }
                        let (key, ids) = (self.settings.faceit_key.clone(), part.clone());
                        tasks.push(Task::perform(blocking(move || clipforge_core::rec::render::faceit_levels(key, ids)), move |r| Msg::Pf(PMsg::Levels(part.clone(), r))));
                    }
                }
                return Task::batch(tasks);
            }
            PMsg::Levels(ids, r) => {
                let got = r.unwrap_or_default();
                for id in ids {
                    let v = got.get(&id).copied();
                    self.pf.levels.insert(id, v);
                }
            }
            PMsg::Filter(s) => {
                if let Some(fr) = &mut self.pf.fr {
                    fr.filter = s;
                }
            }
            PMsg::FriendOpen(id) => {
                self.pf.fr = None;
                self.pf.query.clear();
                return self.pf_load(id, Slot::Main);
            }
            PMsg::FriendVs(id) => {
                self.pf.fr = None;
                return self.pf_load(id, Slot::Vs);
            }
            PMsg::FilterVs => {
                let q = self.pf.fr.as_ref().map(|f| f.filter.trim().to_string()).unwrap_or_default();
                if !q.is_empty() && self.fr_list().is_empty() {
                    self.pf.fr = None;
                    return self.pf_load(q, Slot::Vs);
                }
            }
        }
        Task::none()
    }

    /// Friends matching the filter
    fn fr_list(&self) -> Vec<&steam_web::Friend> {
        let Some(fr) = &self.pf.fr else { return Vec::new() };
        let q = fr.filter.trim().to_lowercase();
        match &fr.res {
            Some(Ok(f)) => f.list.iter().filter(|x| q.is_empty() || x.name.to_lowercase().contains(&q)).collect(),
            _ => Vec::new(),
        }
    }

    /// A number "rolls up" to its value over 0.9 s after loading
    fn cnt(&self, v: Option<f64>, digits: usize, suffix: &str) -> String {
        let Some(v) = v else { return "—".into() };
        let k = crate::anim::progress(self.shown, self.now, 0.05, 0.9, crate::anim::OUT);
        let x = v * k as f64;
        if digits == 0 { format!("{}{suffix}", spaced(x.round() as i64)) } else { format!("{x:.digits$}{suffix}") }
    }

    fn pf_btn<'a>(&self, id: u32, label: String, accent: bool, msg: Msg) -> Element<'a, Msg> {
        let h = self.hv(H::Pf(id));
        let b = container(text(label).font(UI_M).size(12.5).color(if accent { col(INK_DARK) } else { mix(col(TEXT), Color::WHITE, h) })).padding([7, 14]).style(move |_| {
            if accent {
                container::Style {
                    background: Some(crate::grad(1.0)),
                    border: Border { radius: 9.0.into(), ..Default::default() },
                    shadow: sh(Shadow { color: ca(0x7c6cff, 0.25 + 0.25 * h), offset: Vector::new(0.0, 4.0), blur_radius: 14.0 }),
                    ..Default::default()
                }
            } else {
                container::Style {
                    background: Some(Background::Color(white(0.03 + 0.04 * h))),
                    border: Border { color: mix(col(LINE_HI), ca(ACC, 0.6), h), width: 1.0, radius: 9.0.into() },
                    ..Default::default()
                }
            }
        });
        hov(b, id, msg)
    }

    /// Avatar in a circle; size is the diameter
    fn ava<'a>(&self, url: &str, size: f32) -> Element<'a, Msg> {
        match self.img(url) {
            Some(h) => image(h).width(size).height(size).border_radius(size / 2.0).into(),
            None => container(Space::new()).width(size).height(size).style(move |_| container::Style {
                background: Some(Background::Color(white(0.06))),
                border: Border { radius: (size / 2.0).into(), ..Default::default() },
                ..Default::default()
            })
            .into(),
        }
    }

    // ---------- view ----------

    pub(crate) fn profile_page(&self) -> Element<'_, Msg> {
        let mut page = column![self.rise(self.pf_search(), self.enter(0.0))].spacing(18).max_width(1260);
        let pf = &self.pf;
        if let Some(e) = pf.err.as_ref().or(pf.main.as_ref().and_then(|d| d.p.steam_err.as_ref())) {
            page = page.push(text(e.clone()).font(MONO).size(12.5).color(col(RED)));
        }
        let me = self.my_id();
        match (&pf.main, &pf.vs) {
            (None, _) if pf.busy => page = page.push(self.rise(panel(text(t!("Loading profile…")).size(15).color(col(DIM))), self.enter(0.05))),
            (None, _) if self.pt.is_some() && me.is_empty() && pf.err.is_none() => {
                page = page.push(panel(text(t!("No Steam account found on this computer. Enter a SteamID or profile link above.")).size(15).color(col(DIM))));
            }
            (None, _) => {}
            (Some(a), Some(b)) => page = page.push(self.pf_compare(a, b)),
            (Some(s), None) => {
                let d = &s.p;
                page = page.push(self.rise(self.pf_hero(d), self.enter(0.03)));
                page = page.push(self.rise(self.pf_tiles(s), self.enter(0.07)));
                let games = d.fc.as_ref().map_or(&[][..], |f| &f.games[..]);
                if !games.is_empty() {
                    page = page.push(self.rise(self.pf_form(games), self.enter(0.11)));
                }
                if let Some(x) = self.pf_seasons(s) {
                    page = page.push(self.rise(x, self.enter(0.13)));
                }
                if let Some(mid) = self.pf_middle(s) {
                    page = page.push(self.rise(mid, self.enter(0.15)));
                }
                if let Some(r) = &pf.rec {
                    page = page.push(self.rise(self.pf_records(r), self.enter(0.18)));
                    page = page.push(self.rise(self.pf_facts(r), self.enter(0.21)));
                }
                if d.own {
                    page = page.push(self.rise(self.pf_own(), self.enter(0.24)));
                }
            }
        }
        container(page).padding(Padding { top: 48.0, bottom: 40.0, left: 40.0, right: 40.0 }).center_x(Length::Fill).into()
    }

    fn pf_search(&self) -> Element<'_, Msg> {
        let has_key = self.has_key();
        let ph = if has_key { t!("SteamID, Steam or FACEIT link, FACEIT nickname") } else { t!("SteamID or Steam profile link") };
        let q = self.pf.query.trim();
        let input = text_input(ph, &self.pf.query).on_input(|s| Msg::Pf(PMsg::Query(s))).on_submit(Msg::Pf(PMsg::Submit)).font(MONO).size(13.5).padding([11, 14]).style(input_style);
        let mut r = row![input].spacing(10).align_y(iced::Alignment::Center);
        if !q.is_empty() {
            r = r.push(tag(kind_of(q, has_key).to_string(), col(ACC), false));
        }
        let me = !self.my_id().is_empty();
        let go = if self.pf.busy { t!("searching…") } else { t!("search") };
        if !q.is_empty() || me {
            r = r.push(self.pf_btn(HV_GO, go.into(), true, Msg::Pf(PMsg::Submit)));
        }
        if me && self.pf.main.is_some() {
            r = r.push(self.pf_btn(HV_FRIENDS, t!("👥 friends").into(), false, Msg::Pf(PMsg::FriendsOpen)));
        }
        if me && !self.pf.main.as_ref().is_some_and(|d| d.p.own) {
            r = r.push(self.pf_btn(HV_MINE, t!("my profile").into(), false, Msg::Pf(PMsg::Mine)));
        }
        r.into()
    }

    fn pf_hero<'a>(&'a self, d: &'a Player) -> Element<'a, Msg> {
        let s = d.steam.as_ref();
        let p = d.fc.as_ref().map(|f| &f.player);
        let lvl = p.and_then(|p| p.level);
        let tint = lvl.map_or(col(TEAL), |l| col(level_color(l)));
        let name = d.name();

        // avatar in a ring by status, FACEIT level in the corner
        let online = s.map(|s| s.online.as_str()).unwrap_or("offline");
        let ring = match online {
            "in-game" => col(0x90ba3c),
            "online" => col(0x57cbde),
            _ => col(LINE_HI),
        };
        let ava = container(self.ava(&avatar_of(d), 88.0)).padding(3).style(move |_| container::Style {
            border: Border { color: ring, width: 2.0, radius: 50.0.into() },
            shadow: sh(Shadow { color: fade(ring, 0.35), offset: Vector::ZERO, blur_radius: 16.0 }),
            ..Default::default()
        });
        let mut ava = stack![ava];
        if let Some(l) = lvl {
            let c = col(level_color(l));
            let chip = container(text(l.to_string()).font(MONO_B).size(12).color(col(INK_DARK))).padding([2, 7]).style(move |_| container::Style {
                background: Some(Background::Color(c)),
                border: Border { color: col(0x131318), width: 2.0, radius: 999.0.into() },
                ..Default::default()
            });
            ava = ava.push(container(chip).width(Length::Fill).height(Length::Fill).align_x(iced::Alignment::End).align_y(iced::Alignment::End));
        }

        let mut id = column![
            text(if d.own { t!("MY PROFILE") } else { t!("PLAYER PROFILE") }).font(MONO).size(11).color(col(ACC)),
            text(name.clone()).font(HEAD).size(30).color(Color::WHITE).wrapping(text::Wrapping::None),
        ]
        .spacing(6);
        if let (Some(p), Some(s)) = (p, s) {
            if !p.nickname.is_empty() && !s.name.is_empty() && p.nickname != s.name {
                id = id.push(text(format!("Steam: {}", s.name)).font(MONO).size(11.5).color(col(DIM)));
            }
        }

        // chips: status, bans, FACEIT, country, account age
        let mut tags: Vec<Element<Msg>> = Vec::new();
        if let Some(s) = s {
            if !s.online.is_empty() && !s.stale {
                let t = match s.online.as_str() {
                    "in-game" => if s.game.is_empty() { t!("in game").to_string() } else { s.game.clone() },
                    "online" => t!("online").into(),
                    _ => t!("offline").into(),
                };
                tags.push(tag(t, ring, true));
            }
            if !s.online.is_empty() {
                tags.push(if s.vac { tag(t!("VAC ban").into(), col(RED), true) } else { tag(t!("no bans").into(), col(TEAL), true) });
            }
            if !s.trade_ban.is_empty() && s.trade_ban != "None" {
                tags.push(tag(t!("trade ban").into(), col(RED), true));
            }
            if s.limited {
                tags.push(tag(t!("limited account").into(), col(WARN), true));
            }
        }
        if let Some(p) = p {
            if p.verified {
                tags.push(tag(t!("FACEIT: verified").into(), col(TEAL), true));
            }
            if !p.country.is_empty() {
                let reg = if p.region.is_empty() { String::new() } else { format!(" · {}", p.region) };
                tags.push(tag(format!("{}{reg}", p.country.to_uppercase()), col(DIM), false));
            }
        }
        if let Some(s) = s {
            if !s.since.is_empty() {
                // «December 3, 2021» → «2021»
                let y = s.since.rsplit(", ").next().unwrap_or(&s.since);
                tags.push(tag(t!("on Steam since {y}", y), col(DIM), false));
            }
            if !s.public {
                tags.push(tag(t!("profile hidden").into(), col(WARN), true));
            }
            if s.stale {
                tags.push(crate::lobby::tip(tag(t!("Steam didn't respond: showing saved data").into(), col(WARN), true), t!("Steam is rate limiting requests, so this is saved data. It refreshes on its own next time you open it.").into()));
            }
        }
        id = id.push(row(tags).spacing(6).wrap().vertical_spacing(6));

        let me = !self.my_id().is_empty();
        let mut links = row![].spacing(8);
        if d.own {
            links = links.push(self.pf_btn(HV_VS_ME, t!("⚔ compare with a friend").into(), true, Msg::Pf(PMsg::FriendsOpen)));
        } else if me {
            links = links.push(self.pf_btn(HV_VS_ME, t!("⚔ compare with me").into(), true, Msg::Pf(PMsg::CompareMe)));
            if !d.steamid().is_empty() {
                links = links.push(self.pf_btn(HV_HIS_FRIENDS, t!("👥 their friends").into(), false, Msg::Pf(PMsg::FriendsOpen)));
            }
        }
        if let Some(u) = s.map(|s| s.url.clone()).filter(|u| !u.is_empty()) {
            links = links.push(self.pf_btn(HV_STEAM, "Steam ↗".into(), false, Msg::Pf(PMsg::Open(u))));
        }
        if let Some(u) = p.map(|p| p.url.clone()).filter(|u| !u.is_empty()) {
            links = links.push(self.pf_btn(HV_FACEIT, "FACEIT ↗".into(), false, Msg::Pf(PMsg::Open(u))));
        }
        if !d.steamid().is_empty() {
            links = links.push(self.pf_btn(HV_COPY, if self.pf.copied { t!("copied").into() } else { t!("copy SteamID").into() }, false, Msg::Pf(PMsg::Copy)));
        }
        id = id.push(container(links).padding(Padding { top: 4.0, ..Padding::ZERO }));

        let right: Element<Msg> = match (lvl, p.and_then(|p| p.elo)) {
            (Some(l), Some(elo)) => self.pf_elo(l, elo),
            _ => match self.pt.as_ref().filter(|pt| d.own && pt.total > 0) {
                Some(pt) => column![
                    text(self.cnt(Some((pt.total as f64 / 60.0).round()), 0, "")).font(HEAD).size(54).color(tint),
                    text(t!("HOURS IN CS2")).font(MONO).size(11.5).color(col(DIM)),
                ]
                .spacing(2)
                .align_x(iced::Alignment::End)
                .into(),
                None => Space::new().into(),
            },
        };

        let body = row![ava, container(id).width(Length::Fill), right].spacing(24).align_y(iced::Alignment::Center).padding([26, 30]);
        let a = self.enter(0.03);
        let mut bgs = stack![cv(crate::draw::HeroBg { glow: 1.0, alpha: a }).width(Length::Fill).height(Length::Fill)];
        // FACEIT cover, barely visible behind the header
        if let Some(h) = p.and_then(|p| self.img(&p.cover)) {
            bgs = bgs.push(image(h).width(Length::Fill).height(Length::Fill).content_fit(iced::ContentFit::Cover).opacity(0.14_f32).border_radius(14.0));
        }
        // a stack takes its size from the first child while the background is Fill, so the header height is set explicitly
        let inner = stack![bgs, container(body).height(Length::Fill).center_y(Length::Fill)].height(236);
        container(inner)
            .style(move |_| container::Style {
                border: Border { color: fade(tint, 0.18), width: 1.0, radius: 14.0.into() },
                shadow: sh(Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.3), offset: Vector::new(0.0, 18.0), blur_radius: 40.0 }),
                background: Some(Background::Color(col(crate::PANEL))),
                ..Default::default()
            })
            .into()
    }

    /// FACEIT level: the ring shows progress to the next level
    fn pf_elo<'a>(&self, level: u32, elo: u32) -> Element<'a, Msg> {
        let lo = LEVELS.get(level as usize).copied().unwrap_or(0);
        let hi = LEVELS.get(level as usize + 1).copied();
        let k = hi.map_or(1.0, |hi| ((elo as f32 - lo as f32) / (hi - lo) as f32).clamp(0.0, 1.0));
        let grow = crate::anim::progress(self.shown, self.now, 0.1, 1.0, crate::anim::OUT);
        let c = level_color(level);
        let ring = cv(Ring { k: k * grow, color: col(c), level }).width(112).height(112);
        let sub = match hi {
            Some(hi) => t!("{e} Elo to level {l}", e = hi.saturating_sub(elo), l = level + 1),
            None => t!("max level").into(),
        };
        row![ring, column![text(self.cnt(Some(elo as f64), 0, "")).font(HEAD).size(34).color(Color::WHITE), text(t!("FACEIT ELO")).font(MONO).size(10.5).color(col(DIM)), text(sub).font(MONO).size(11).color(col(DIM))].spacing(3)]
            .spacing(16)
            .align_y(iced::Alignment::Center)
            .into()
    }

    /// No FACEIT stats: a hint to add the key, or "no account"
    fn pf_cta<'a>(&self, no_fc: &str) -> Element<'a, Msg> {
        let (t, b) = if self.has_key() {
            (t!("No FACEIT account").to_string(), no_fc.to_string())
        } else {
            (t!("Connect FACEIT").to_string(), t!("With a FACEIT Data API key you get level and Elo, win rate, K/D, ADR, the last 30 matches form, seasons and map stats here. The key is free.").to_string())
        };
        let mut r = row![column![text(t).font(UI_M).size(17).color(Color::WHITE), text(b).size(13.5).color(col(DIM))].spacing(6).width(Length::Fill)]
            .spacing(18)
            .align_y(iced::Alignment::Center);
        if !self.has_key() {
            r = r.push(self.pf_btn(HV_SETTINGS, t!("open settings").into(), true, Msg::Tab(crate::tab::SETTINGS)));
        }
        panel(r)
    }

    fn pf_tiles<'a>(&'a self, s: &'a Shown) -> Element<'a, Msg> {
        let Some(st) = &s.sum else {
            return self.pf_cta(t!("This player has no FACEIT CS2 profile, showing what Steam has."));
        };
        let life = s.p.fc.as_ref().map(|f| f.life.clone()).unwrap_or_default();
        let wins = profile::num(&life["Wins"]).map_or("—".to_string(), |w| spaced(w as i64));
        let cur = profile::num(&life["Current Win Streak"]).unwrap_or(0.0);
        let trend = |now: Option<f64>, was: Option<f64>, digits: usize| -> Element<'a, Msg> {
            let Some(now) = now else { return text("").into() };
            let (arrow, c) = match was {
                Some(w) if now >= w => ("▲ ", col(TEAL)),
                Some(_) => ("▼ ", col(RED)),
                None => ("", col(DIM)),
            };
            text(t!("{v} over 30 matches", v = format!("{arrow}{now:.digits$}"))).size(12.5).color(c).wrapping(text::Wrapping::None).into()
        };
        let dots: Element<Msg> = row(st.recent.iter().map(|&w| {
            let c = if w { col(TEAL) } else { col(RED) };
            container(text(if w { "W" } else { "L" }).font(MONO_B).size(9.5).color(col(INK_DARK))).width(16).height(16).center_x(16).center_y(16).style(move |_| container::Style {
                background: Some(Background::Color(c)),
                border: Border { radius: 4.0.into(), ..Default::default() },
                ..Default::default()
            })
            .into()
        }))
        .spacing(3)
        .into();
        let tiles: Vec<(&str, String, Element<Msg>, bool)> = vec![
            (t!("MATCHES"), self.cnt(st.matches, 0, ""), text(t!("{wins} wins", wins)).size(12.5).color(col(DIM)).into(), false),
            (t!("WIN RATE"), self.cnt(st.wr, 0, "%"), dots, true),
            ("K/D", self.cnt(st.kd, 2, ""), trend(st.kd30, st.kd, 2), false),
            (t!("HEADSHOTS"), self.cnt(st.hs, 0, "%"), text(st.hs30.map_or(String::new(), |h| t!("{h}% last 30 matches", h = h.round()))).size(12.5).color(col(DIM)).into(), false),
            ("ADR", self.cnt(st.adr, 1, ""), text(t!("damage per round")).size(12.5).color(col(DIM)).into(), false),
            (t!("BEST STREAK"), self.cnt(st.streak, 0, ""), text(t!("current: {cur}", cur)).size(12.5).color(col(DIM)).into(), false),
        ];
        let items: Vec<Element<Msg>> = tiles
            .into_iter()
            .enumerate()
            .map(|(i, (label, value, sub, accent))| {
                let h = self.hv(H::Pf(HV_TILE + i as u32));
                let body = column![
                    text(label).font(MONO).size(10.5).color(col(DIM)),
                    text(value).font(HEAD).size(26).color(if accent { col(TEAL) } else { Color::WHITE }),
                    sub,
                    Space::new().height(4),
                    cv(crate::draw::Underline(h)).width(Length::Fill).height(2),
                ]
                .spacing(6);
                let tile = container(body).padding(Padding { top: 16.0, bottom: 14.0, left: 18.0, right: 18.0 }).width(Length::Fill).style(move |_| card_style(1.0, h));
                mouse_area(tile).on_enter(Msg::Hover(H::Pf(HV_TILE + i as u32), true)).on_exit(Msg::Hover(H::Pf(HV_TILE + i as u32), false)).into()
            })
            .collect();
        equal(items, 12.0).into()
    }

    fn pf_form<'a>(&'a self, games: &'a [Game]) -> Element<'a, Msg> {
        let w = games.iter().filter(|g| g.win).count();
        let grow = crate::anim::progress(self.shown, self.now, 0.15, 0.8, crate::anim::OUT);
        let chart = cv(Form { games, grow }).width(Length::Fill).height(170);
        panel(column![head(t!("Form"), t!("K/D over the last {n} matches · {w} wins", n = games.len(), w)), chart].spacing(16))
    }

    /// FACEIT matchmaking seasons: matches, win rate, K/D, ADR, best match
    fn pf_seasons<'a>(&'a self, s: &'a Shown) -> Option<Element<'a, Msg>> {
        let pid = &s.p.fc.as_ref()?.player.id;
        let st = self.pf.seasons.get(pid)?;
        let body: Element<Msg> = match st {
            None => text(t!("Counting FACEIT seasons…")).size(14).color(col(DIM)).into(),
            Some(Err(e)) => text(e.clone()).font(MONO).size(12.5).color(col(WARN)).into(),
            Some(Ok(l)) if l.is_empty() => text(t!("No matches in FACEIT matchmaking seasons.")).size(14).color(col(DIM)).into(),
            Some(Ok(l)) => {
                let grow = crate::anim::progress(self.shown, self.now, 0.2, 0.8, crate::anim::OUT);
                let elo = s.sum.as_ref().and_then(|x| x.elo);
                grid(l.iter().enumerate().map(|(i, x)| self.season_card(i, x, grow, elo)).collect(), l.len().clamp(1, 4), 10.0)
            }
        };
        let meta = match st {
            Some(Ok(l)) if !l.is_empty() => {
                let n: u32 = l.iter().map(|x| x.n).sum();
                t!("matchmaking · {s} seasons · {n} matches", s = l.len(), n)
            }
            _ => t!("matchmaking").into(),
        };
        Some(panel(column![head(t!("FACEIT seasons"), meta), body].spacing(14)))
    }

    fn season_card<'a>(&self, i: usize, x: &'a Season, grow: f32, elo: Option<u32>) -> Element<'a, Msg> {
        let day = |t: u64| {
            let l = Local::at(t);
            format!("{:02}.{:02}.{:02}", l.d, l.mo, l.y % 100)
        };
        let month = if x.end == 0 { t!("since {d}", d = day(x.start)) } else { format!("{} – {}", day(x.start), day(x.end)) };
        let wr = x.wr().unwrap_or(0);
        let c = if wr >= 50 { col(TEAL) } else { col(RED) };
        let mut top = row![text(t!("SEASON {n}", n = x.number)).font(MONO_B).size(11).color(col(ACC)), text(month).font(MONO).size(11).color(col(DIM))].spacing(8).align_y(iced::Alignment::Center);
        top = top.push(space::horizontal());
        if x.current {
            top = top.push(container(text(t!("live")).font(MONO_B).size(9.5).color(col(INK_DARK))).padding([1, 6]).style(|_| container::Style {
                background: Some(Background::Color(col(TEAL))),
                border: Border { radius: 4.0.into(), ..Default::default() },
                ..Default::default()
            }));
        }
        let big = row![
            text(format!("{wr}%")).font(HEAD).size(26).color(c),
            column![text(format!("{}W · {}L", x.w, x.n - x.w)).font(MONO_B).size(12).color(Color::WHITE), text(clipforge_core::i18n::plural(x.n as u64, "{n} match", "{n} matches")).font(MONO).size(10.5).color(col(DIM))].spacing(2),
        ]
        .spacing(12)
        .align_y(iced::Alignment::Center);
        let kd = x.kd().unwrap_or(0.0);
        let nums = row![
            text(format!("K/D {kd:.2}")).font(MONO).size(11.5).color(if kd >= 1.0 { col(TEAL) } else { col(RED) }),
            text(x.adr.map_or(String::new(), |a| format!("ADR {}", a.round()))).font(MONO).size(11.5).color(col(TEXT)),
            text(x.hs.map_or(String::new(), |h| format!("HS {}%", h.round()))).font(MONO).size(11.5).color(col(TEXT)),
        ]
        .spacing(12);
        let mut c2 = column![top, big, hbar(wr as f32 / 100.0 * grow, c), nums].spacing(10);
        if let Some(e) = elo.filter(|_| x.current) {
            c2 = c2.push(text(t!("Elo now: {e}", e = spaced(e as i64))).font(MONO).size(11).color(col(WARN)));
        }
        if let Some(b) = &x.best {
            c2 = c2.push(text(t!("best: {map} · {k}-{d} · {s}", map = home::map_name(&b.map), k = b.k, d = b.d, s = b.score)).font(MONO).size(10.5).color(col(DIM)));
        }
        let id = HV_SEASON + i as u32;
        let h = self.hv(H::Pf(id));
        let card = container(c2).padding([14, 16]).width(Length::Fill).style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.2 + 0.08 * h))),
            border: Border { color: mix(col(LINE), fade(c, 0.6), 0.25 + 0.5 * h), width: 1.0, radius: 12.0.into() },
            ..Default::default()
        });
        match x.best.as_ref().filter(|b| !b.id.is_empty()) {
            Some(b) => crate::lobby::tip(hov(card, id, Msg::Pf(PMsg::Open(room(&b.id)))), t!("open the season's best match on FACEIT").into()),
            None => card.into(),
        }
    }

    /// "Who you are in CS" at full width, recent matches and maps under it at the same height
    fn pf_middle<'a>(&'a self, s: &'a Shown) -> Option<Element<'a, Msg>> {
        let f = s.p.fc.as_ref()?;
        let mut out = column![].spacing(18);
        if let Some(r) = &self.pf.rec {
            out = out.push(self.pf_type(r));
        }
        let best = s.sum.as_ref().and_then(|x| x.best_map.clone());
        let mut pair: Vec<Element<Msg>> = Vec::new();
        if !f.games.is_empty() {
            pair.push(self.pf_last(&f.games));
        }
        if f.maps.iter().any(|m| m.n >= 3) {
            pair.push(self.pf_maps(&f.maps, best));
        }
        if pair.is_empty() && self.pf.rec.is_none() {
            return None;
        }
        if !pair.is_empty() {
            out = out.push(equal(pair, 18.0));
        }
        Some(out.into())
    }

    fn pf_type<'a>(&'a self, r: &'a Records) -> Element<'a, Msg> {
        let main = row![
            text(r.kind.icon).size(34),
            column![text(r.kind.name).font(UI_B).size(18).color(Color::WHITE), text(r.kind.why.clone()).size(13).color(col(DIM))].spacing(3),
        ]
        .spacing(14)
        .align_y(iced::Alignment::Center);
        let grow = crate::anim::progress(self.shown, self.now, 0.2, 0.8, crate::anim::OUT);
        let parts = row(r.parts.iter().enumerate().map(|(i, p)| {
            let best = r.best_part == Some(i);
            let c = if best { col(TEAL) } else { col(ACC) };
            let k = p.wr.unwrap_or(0) as f32 / 100.0 * grow;
            let on = (k * 1000.0).round() as u16;
            let mut bar = column![];
            if on < 1000 {
                bar = bar.push(Space::new().height(Length::FillPortion(1000 - on)));
            }
            if on > 0 {
                bar = bar.push(container(Space::new()).width(Length::Fill).height(Length::FillPortion(on)).style(move |_| container::Style {
                    background: Some(Background::Color(fade(c, if best { 0.9 } else { 0.55 }))),
                    border: Border { radius: 4.0.into(), ..Default::default() },
                    ..Default::default()
                }));
            }
            let bar = container(bar).width(28).height(64).style(|_| container::Style {
                background: Some(Background::Color(white(0.04))),
                border: Border { radius: 4.0.into(), ..Default::default() },
                ..Default::default()
            });
            let cell = column![
                bar,
                text(p.wr.map_or("—".to_string(), |w| format!("{w}%"))).font(MONO_B).size(12).color(if best { col(TEAL) } else { Color::WHITE }),
                text(format!("{} {}", p.icon, p.name)).size(12).color(col(DIM)),
            ]
            .spacing(6)
            .align_x(iced::Alignment::Center)
            .width(Length::Fill);
            let hint = match p.kd {
                Some(kd) if p.n > 0 => format!("{}, K/D {kd:.2}", clipforge_core::i18n::plural(p.n as u64, "{n} match", "{n} matches")),
                _ => t!("no matches").into(),
            };
            crate::lobby::tip(cell, hint)
        }))
        .spacing(8);
        let note = match r.best_part {
            Some(i) => t!("you play best {when}", when = r.parts[i].name),
            None => t!("not enough matches to tell when you play best").into(),
        };
        let left = column![main, text(note).size(12.5).color(col(DIM))].spacing(14).width(Length::FillPortion(1));
        let body = row![left, container(parts).width(Length::FillPortion(1))].spacing(28).align_y(iced::Alignment::Center);
        panel(column![head(t!("Who you are in CS"), t!("from {n} matches", n = r.n)), body].spacing(16))
    }

    fn pf_last<'a>(&'a self, games: &'a [Game]) -> Element<'a, Msg> {
        let rows = column(games.iter().rev().take(10).enumerate().map(|(i, g)| {
            let id = HV_ROW + i as u32;
            let h = self.hv(H::Pf(id));
            let rc = if g.win { col(TEAL) } else { col(RED) };
            let tint = col(home::map_tint(&g.map));
            let res = container(text(if g.win { "W" } else { "L" }).font(MONO_B).size(11).color(rc)).width(24).height(24).center_x(24).center_y(24).style(move |_| container::Style {
                background: Some(Background::Color(fade(rc, 0.12))),
                border: Border { color: fade(rc, 0.45), width: 1.0, radius: 6.0.into() },
                ..Default::default()
            });
            let stripe = container(Space::new()).width(3).height(18).style(move |_| container::Style {
                background: Some(Background::Color(tint)),
                border: Border { radius: 2.0.into(), ..Default::default() },
                ..Default::default()
            });
            let adr = g.adr.map_or(String::new(), |a| format!("{} ADR", a.round()));
            let r = row![
                res,
                stripe,
                text(home::map_name(&g.map)).font(UI_M).size(13.5).color(Color::WHITE).width(Length::FillPortion(3)),
                text(g.score.clone()).font(MONO).size(12).color(col(TEXT)).width(Length::FillPortion(2)),
                text(format!("{}-{}-{}", g.k, g.d, g.a)).font(MONO).size(12).color(col(TEXT)).width(Length::FillPortion(2)),
                text(format!("{:.2}", g.kd)).font(MONO_B).size(12).color(if g.kd >= 1.0 { col(TEAL) } else { col(RED) }).width(Length::FillPortion(1)),
                text(adr).font(MONO).size(11.5).color(col(DIM)).width(Length::FillPortion(2)),
                text(dd_mm(g.t)).font(MONO).size(11.5).color(col(DIM)),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center);
            let body = container(r).padding([7, 8]).style(move |_| container::Style {
                background: Some(Background::Color(white(0.035 * h))),
                border: Border { radius: 8.0.into(), ..Default::default() },
                ..Default::default()
            });
            if g.id.is_empty() { body.into() } else { crate::lobby::tip(hov(body, id, Msg::Pf(PMsg::Open(room(&g.id)))), t!("open the match on FACEIT").into()) }
        }))
        .spacing(2);
        panel(column![head(t!("Recent matches"), "FACEIT".into()), rows].spacing(12))
    }

    fn pf_maps<'a>(&'a self, maps: &'a [FcMap], best: Option<String>) -> Element<'a, Msg> {
        let grow = crate::anim::progress(self.shown, self.now, 0.2, 0.8, crate::anim::OUT);
        let list = column(maps.iter().filter(|m| m.n >= 3).take(8).map(|m| {
            let is_best = best.as_deref() == Some(m.id.as_str());
            let tint = col(home::map_tint(&m.id));
            let pic: Element<Msg> = match self.img(&m.img) {
                Some(h) => image(h).width(76).height(42).content_fit(iced::ContentFit::Cover).border_radius(7.0).into(),
                None => container(Space::new()).width(76).height(42).style(move |_| container::Style {
                    background: Some(Background::Color(fade(tint, 0.18))),
                    border: Border { radius: 7.0.into(), ..Default::default() },
                    ..Default::default()
                })
                .into(),
            };
            let kd = m.kd.map_or(String::new(), |k| format!(" · K/D {k:.2}"));
            let mut name = row![text(home::map_name(&m.id)).font(UI_M).size(14).color(Color::WHITE)].spacing(8).align_y(iced::Alignment::Center);
            if is_best {
                name = name.push(container(text(t!("best")).font(MONO_B).size(9.5).color(col(INK_DARK))).padding([1, 6]).style(|_| container::Style {
                    background: Some(Background::Color(col(TEAL))),
                    border: Border { radius: 4.0.into(), ..Default::default() },
                    ..Default::default()
                }));
            }
            let r = row![
                pic,
                column![name, text(format!("{}{kd}", clipforge_core::i18n::plural(m.n as u64, "{n} match", "{n} matches"))).font(MONO).size(11).color(col(DIM))].spacing(3).width(Length::Fill),
                column![
                    text(format!("{}%", m.wr.round())).font(MONO_B).size(13).color(if is_best { col(TEAL) } else { Color::WHITE }),
                    container(hbar(m.wr as f32 / 100.0 * grow, if is_best { col(TEAL) } else { tint })).width(90),
                ]
                .spacing(5)
                .align_x(iced::Alignment::End),
            ]
            .spacing(14)
            .align_y(iced::Alignment::Center);
            container(r).padding([6, 0]).into()
        }))
        .spacing(4);
        let meta = best.map_or(String::new(), |b| t!("best: {map}", map = home::map_name(&b)));
        panel(column![head(t!("Maps"), meta), list].spacing(12))
    }

    fn pf_records<'a>(&'a self, r: &'a Records) -> Element<'a, Msg> {
        let items: Vec<Element<Msg>> = r
            .recs
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let id = HV_REC + i as u32;
                let h = self.hv(H::Pf(id));
                let tint = col(home::map_tint(&x.game.map));
                let vc = if x.bad { col(RED) } else { Color::WHITE };
                let when = if x.game.t > 0 {
                    let l = Local::at(x.game.t);
                    format!("{:02}.{:02}.{:02}", l.d, l.mo, l.y % 100)
                } else {
                    String::new()
                };
                let body = column![
                    row![text(x.icon).size(18), text(x.label.to_uppercase()).font(MONO).size(10).color(col(DIM))].spacing(8).align_y(iced::Alignment::Center),
                    text(x.value.clone()).font(HEAD).size(21).color(vc),
                    text(format!("{} · {} {} · {when}", home::map_name(&x.game.map), if x.game.win { "W" } else { "L" }, x.game.score)).font(MONO).size(10.5).color(col(DIM)),
                ]
                .spacing(8);
                let c = container(body).padding([14, 16]).width(Length::Fill).style(move |_| container::Style {
                    background: Some(Background::Color(mix(Color::from_rgba(0.0, 0.0, 0.0, 0.2), fade(tint, 0.12), 0.4 + 0.6 * h))),
                    border: Border { color: mix(col(LINE), fade(tint, 0.6), h), width: 1.0, radius: 11.0.into() },
                    ..Default::default()
                });
                if x.game.id.is_empty() { c.into() } else { crate::lobby::tip(hov(c, id, Msg::Pf(PMsg::Open(room(&x.game.id)))), t!("open the match on FACEIT").into()) }
            })
            .collect();
        panel(column![head(t!("Records"), t!("last {n} matches", n = r.n)), grid(items, 4, 10.0)].spacing(14))
    }

    fn pf_facts<'a>(&'a self, r: &'a Records) -> Element<'a, Msg> {
        let n = r.facts.len();
        let mut list = column![];
        for (i, (icon, t)) in r.facts.iter().enumerate() {
            list = list.push(container(row![text(*icon).size(16).width(24), text(t.clone()).size(14).color(col(TEXT))].spacing(12).align_y(iced::Alignment::Center)).padding([9, 0]));
            if i + 1 < n {
                list = list.push(line());
            }
        }
        panel(column![head(t!("Fun facts"), t!("from the last {n} matches", n = r.n)), list].spacing(10))
    }

    /// Your own: what clipforge recorded while you played (GSI history) and Steam hours
    fn pf_own(&self) -> Element<'_, Msg> {
        let hist = &self.home.history.matches;
        let (k, d, hs) = hist.iter().fold((0u32, 0u32, 0u32), |a, m| (a.0 + m.kills, a.1 + m.deaths, a.2 + m.hs));
        let mut guns: HashMap<&str, u32> = HashMap::new();
        for m in hist {
            for (w, n) in &m.weapons {
                *guns.entry(w.as_str()).or_default() += n;
            }
        }
        let mut top: Vec<(&str, u32)> = guns.into_iter().collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        top.truncate(5);
        let rounds: Vec<_> = hist.iter().flat_map(|m| m.rounds.iter()).filter(|r| !r.tags.is_empty()).collect();
        let aces = rounds.iter().filter(|r| r.kills >= 5).count();
        let fours = rounds.iter().filter(|r| r.kills == 4).count();
        let pt = self.pt.as_ref();
        let has = !hist.is_empty();
        let nums = [
            (self.cnt(pt.filter(|p| p.total > 0).map(|p| (p.total as f64 / 60.0).round()), 0, ""), t!("hours in CS2"), Color::WHITE),
            (self.cnt(pt.map(|p| (p.two_weeks as f64 / 6.0).round() / 10.0), 1, ""), t!("hours in 2 weeks"), Color::WHITE),
            (self.cnt(Some(hist.len() as f64), 0, ""), t!("matches recorded"), Color::WHITE),
            (if has { home::kd(k, d) } else { "—".into() }, "K/D", col(TEAL)),
            (if has { format!("{}%", home::pct(hs, k)) } else { "—".into() }, t!("headshots"), Color::WHITE),
            (format!("{aces} / {fours}"), t!("aces / 4K"), Color::WHITE),
        ];
        let cells: Vec<Element<Msg>> = nums.into_iter().map(|(v, l, c)| App::stat(v, l.into(), c)).collect();
        let grow = crate::anim::progress(self.shown, self.now, 0.25, 0.8, crate::anim::OUT);
        let right: Element<Msg> = if top.is_empty() {
            text(t!("Play a match with FragLight open and your favorite weapons, aces and K/D show up here.")).size(14).color(col(DIM)).into()
        } else {
            let max = top[0].1.max(1) as f32;
            column(top.iter().map(|(w, n)| {
                row![
                    text(home::weapon(w)).font(UI_M).size(13.5).color(Color::WHITE).wrapping(text::Wrapping::None).width(150),
                    container(hbar(*n as f32 / max * grow, col(ACC))).width(Length::Fill),
                    text(n.to_string()).font(MONO_B).size(12.5).color(col(TEXT)).width(44).align_x(alignment::Horizontal::Right),
                ]
                .spacing(12)
                .align_y(iced::Alignment::Center)
                .into()
            }))
            .spacing(12)
            .into()
        };
        let body = row![container(grid(cells, 3, 10.0)).width(Length::FillPortion(1)), container(right).width(Length::FillPortion(1)).center_y(Length::Shrink)].spacing(28).align_y(iced::Alignment::Center);
        panel(column![head(t!("From your games"), t!("recorded by FragLight while it's open").into()), body].spacing(16))
    }

    // ---------- compare ----------

    fn pf_compare<'a>(&'a self, a: &'a Shown, b: &'a Shown) -> Element<'a, Msg> {
        let name_b = b.p.name();
        let bar_row = row![
            self.pf_btn(HV_BACK, t!("← back to profile").into(), false, Msg::Pf(PMsg::CloseVs)),
            space::horizontal(),
            crate::lobby::tip(self.pf_btn(HV_SWAP, "⇄".into(), false, Msg::Pf(PMsg::Swap)), t!("swap sides").into()),
            self.pf_btn(HV_OPEN_B, t!("open {name_b}'s profile", name_b), false, Msg::Pf(PMsg::OpenB)),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);

        let (sa, sb) = (a.sum.as_ref(), b.sum.as_ref());
        let recent_w = |s: Option<&Summary>| s.filter(|s| !s.recent.is_empty()).map(|s| s.recent.iter().filter(|w| **w).count() as f64);
        // (label, A, B, decimals, suffix)
        let rows: Vec<(&str, Option<f64>, Option<f64>, usize, &str)> = vec![
            (t!("FACEIT Elo"), sa.and_then(|s| s.elo).map(|x| x as f64), sb.and_then(|s| s.elo).map(|x| x as f64), 0, ""),
            (t!("matches"), sa.and_then(|s| s.matches), sb.and_then(|s| s.matches), 0, ""),
            (t!("win rate"), sa.and_then(|s| s.wr), sb.and_then(|s| s.wr), 0, "%"),
            ("K/D", sa.and_then(|s| s.kd), sb.and_then(|s| s.kd), 2, ""),
            (t!("K/D last 30 matches"), sa.and_then(|s| s.kd30), sb.and_then(|s| s.kd30), 2, ""),
            (t!("headshots"), sa.and_then(|s| s.hs), sb.and_then(|s| s.hs), 0, "%"),
            ("ADR", sa.and_then(|s| s.adr), sb.and_then(|s| s.adr), 1, ""),
            (t!("best streak"), sa.and_then(|s| s.streak), sb.and_then(|s| s.streak), 0, ""),
            (t!("wins of the last 5"), recent_w(sa), recent_w(sb), 0, ""),
        ];
        // -1 means A is better, 1 means B
        let win = |x: Option<f64>, y: Option<f64>| match (x, y) {
            (Some(x), Some(y)) if x > y => -1,
            (Some(x), Some(y)) if y > x => 1,
            _ => 0,
        };
        let score = (rows.iter().filter(|r| win(r.1, r.2) < 0).count(), rows.iter().filter(|r| win(r.1, r.2) > 0).count());
        let both = sa.is_some() && sb.is_some();

        let vs: Element<Msg> = {
            let mut c = column![text("VS").font(HEAD).size(30).color(fade(Color::WHITE, 0.85))].spacing(4).align_x(iced::Alignment::Center);
            if both {
                let lead = |me: usize, other: usize| if me > other { col(TEAL) } else { col(DIM) };
                c = c.push(row![
                    text(score.0.to_string()).font(HEAD).size(22).color(lead(score.0, score.1)),
                    text(":").font(HEAD).size(22).color(col(DIM)),
                    text(score.1.to_string()).font(HEAD).size(22).color(lead(score.1, score.0)),
                ]);
                c = c.push(text(t!("BY STATS")).font(MONO).size(10).color(col(DIM)));
            }
            container(c).width(150).center_x(150).into()
        };
        let head_row = row![self.vs_side(a, false, both && score.0 > score.1), vs, self.vs_side(b, true, both && score.1 > score.0)].align_y(iced::Alignment::Center).padding([22, 26]);
        let head_card = container(head_row).width(Length::Fill).style(|_| card_style(1.0, 0.0));

        let grow = crate::anim::progress(self.shown, self.now, 0.1, 0.8, crate::anim::OUT);
        let mut page = column![self.rise(bar_row, self.enter(0.0)), self.rise(head_card, self.enter(0.03))].spacing(18);
        if !both {
            let who = if sa.is_none() { a.p.name() } else { b.p.name() };
            let cta = if self.has_key() {
                panel(column![
                    text(t!("Nothing to compare")).font(UI_M).size(17).color(Color::WHITE),
                    text(t!("{who} has no FACEIT CS2 profile, so there are no stats to compare.", who)).size(13.5).color(col(DIM)),
                ]
                .spacing(6))
            } else {
                self.pf_cta("")
            };
            return page.push(self.rise(cta, self.enter(0.07))).into();
        }

        let stats = column(rows.iter().map(|(label, x, y, digits, suf)| {
            let w = win(*x, *y);
            let max = x.unwrap_or(0.0).max(y.unwrap_or(0.0)).max(1e-9);
            let fmt = |v: Option<f64>| v.map_or("—".to_string(), |v| format!("{v:.digits$}{suf}"));
            let vc = |me: i32| if w == me { col(TEAL) } else if w == -me { fade(col(TEXT), 0.6) } else { Color::WHITE };
            let bc = |me: i32| if w == me { col(TEAL) } else { fade(col(ACC), 0.45) };
            row![
                text(fmt(*x)).font(MONO_B).size(15).color(vc(-1)).width(90).align_x(alignment::Horizontal::Right),
                container(bar(x.unwrap_or(0.0) as f32 / max as f32 * grow, bc(-1), true)).width(Length::Fill),
                text(label.to_uppercase()).font(MONO).size(10.5).color(col(DIM)).width(180).align_x(alignment::Horizontal::Center),
                container(bar(y.unwrap_or(0.0) as f32 / max as f32 * grow, bc(1), false)).width(Length::Fill),
                text(fmt(*y)).font(MONO_B).size(15).color(vc(1)).width(90),
            ]
            .spacing(14)
            .align_y(iced::Alignment::Center)
            .into()
        }))
        .spacing(14);
        page = page.push(self.rise(panel(column![head(t!("Stats"), "FACEIT · CS2".into()), stats].spacing(16)), self.enter(0.07)));

        // maps both have played, by total matches
        let ma = a.p.fc.as_ref().map_or(&[][..], |f| &f.maps[..]);
        let mb = b.p.fc.as_ref().map_or(&[][..], |f| &f.maps[..]);
        let mut common: Vec<(&FcMap, &FcMap)> = ma.iter().filter_map(|x| mb.iter().find(|y| y.id == x.id).map(|y| (x, y))).collect();
        common.sort_by(|p, q| (q.0.n + q.1.n).cmp(&(p.0.n + p.1.n)));
        common.truncate(8);
        let maps: Element<Msg> = if common.is_empty() {
            text(t!("No maps in common yet")).size(14).color(col(DIM)).into()
        } else {
            column(common.iter().map(|(x, y)| {
                let w = if x.wr > y.wr { -1 } else if y.wr > x.wr { 1 } else { 0 };
                let tint = col(home::map_tint(&x.id));
                let side = |m: &FcMap, me: i32, right: bool| -> Element<'a, Msg> {
                    let c = if w == me { col(TEAL) } else { Color::WHITE };
                    let kd = m.kd.map_or(String::new(), |k| format!(" · K/D {k:.2}"));
                    let al = if right { iced::Alignment::Start } else { iced::Alignment::End };
                    column![
                        text(format!("{}%", m.wr.round())).font(MONO_B).size(14).color(c),
                        text(format!("{}{kd}", clipforge_core::i18n::plural(m.n as u64, "{n} match", "{n} matches"))).font(MONO).size(10.5).color(col(DIM)),
                        bar(m.wr as f32 / 100.0 * grow, if w == me { col(TEAL) } else { tint }, !right),
                    ]
                    .spacing(4)
                    .align_x(al)
                    .width(Length::Fill)
                    .into()
                };
                let pic: Element<Msg> = match self.img(&x.img).or_else(|| self.img(&y.img)) {
                    Some(h) => image(h).width(120).height(40).content_fit(iced::ContentFit::Cover).border_radius(7.0).opacity(0.5_f32).into(),
                    None => Space::new().width(120).height(40).into(),
                };
                let mid = stack![pic, container(text(home::map_name(&x.id)).font(UI_B).size(14).color(Color::WHITE)).width(120).height(40).center_x(120).center_y(40)];
                container(row![side(x, -1, false), mid, side(y, 1, true)].spacing(18).align_y(iced::Alignment::Center))
                    .padding([8, 12])
                    .style(move |_| container::Style {
                        background: Some(Background::Color(mix(Color::from_rgba(0.0, 0.0, 0.0, 0.2), fade(tint, 0.08), 0.5))),
                        border: Border { color: col(LINE), width: 1.0, radius: 10.0.into() },
                        ..Default::default()
                    })
                    .into()
            }))
            .spacing(8)
            .into()
        };
        page = page.push(self.rise(panel(column![head(t!("Maps"), t!("win rate and K/D on maps both have played").into()), maps].spacing(14)), self.enter(0.1)));
        page.into()
    }

    /// A side in the compare header: avatar, name, Elo; lead means ahead on stats
    fn vs_side<'a>(&'a self, s: &'a Shown, right: bool, lead: bool) -> Element<'a, Msg> {
        let lvl = s.sum.as_ref().and_then(|x| x.level);
        let c = lvl.map_or(col(TEAL), |l| col(level_color(l)));
        let ring = if lead { col(TEAL) } else { fade(c, 0.6) };
        let ava = container(self.ava(&avatar_of(&s.p), 64.0)).padding(3).style(move |_| container::Style {
            border: Border { color: ring, width: 2.0, radius: 40.0.into() },
            shadow: sh(Shadow { color: if lead { fade(ring, 0.4) } else { Color::TRANSPARENT }, offset: Vector::ZERO, blur_radius: 18.0 }),
            ..Default::default()
        });
        let elo = match s.sum.as_ref().and_then(|x| x.elo) {
            Some(e) => format!("{} ELO{}", spaced(e as i64), lvl.map_or(String::new(), |l| format!(" · {l} lvl"))),
            None => t!("no FACEIT").into(),
        };
        let elo = if s.p.own { t!("{elo} · that's you", elo) } else { elo };
        let al = if right { iced::Alignment::End } else { iced::Alignment::Start };
        let who = column![text(s.p.name()).font(HEAD).size(22).color(Color::WHITE).wrapping(text::Wrapping::None), text(elo).font(MONO).size(11.5).color(c)].spacing(4).align_x(al);
        let r = if right { row![who, ava] } else { row![ava, who] };
        container(r.spacing(16).align_y(iced::Alignment::Center)).width(Length::Fill).align_x(al).into()
    }

    // ---------- friends ----------

    /// Friends panel on the right, over the window
    pub(crate) fn pf_modal(&self) -> Option<Element<'_, Msg>> {
        let fr = self.pf.fr.as_ref()?;
        let mut head_row = row![column![
            text(if fr.own { t!("MY FRIENDS") } else { t!("PLAYER'S FRIENDS") }).font(MONO).size(10.5).color(col(ACC)),
            text(if fr.own { t!("Friends").to_string() } else { fr.name.clone() }).font(HEAD).size(22).color(Color::WHITE).wrapping(text::Wrapping::None),
        ]
        .spacing(4)
        .width(Length::Fill)]
        .spacing(12)
        .align_y(iced::Alignment::Center);
        if let Some(Ok(f)) = &fr.res {
            if !f.private {
                head_row = head_row.push(
                    column![
                        text(f.list.len().to_string()).font(HEAD).size(18).color(Color::WHITE),
                        text(if f.local { t!("from Steam on this PC") } else { t!("from the Steam profile") }).font(MONO).size(9.5).color(col(DIM)),
                    ]
                    .align_x(iced::Alignment::End),
                );
            }
        }
        head_row = head_row.push(self.pf_btn(HV_FR_CLOSE, "✕".into(), false, Msg::Pf(PMsg::FriendsClose)));

        let list = self.fr_list();
        let as_query = !fr.filter.trim().is_empty() && list.is_empty() && matches!(fr.res, Some(Ok(_)));
        let input = text_input(t!("find a friend or paste a link to any player"), &fr.filter)
            .on_input(|s| Msg::Pf(PMsg::Filter(s)))
            .on_submit(Msg::Pf(PMsg::FilterVs))
            .font(MONO)
            .size(12.5)
            .padding([10, 12])
            .style(input_style);
        let mut filter = row![input].spacing(8).align_y(iced::Alignment::Center);
        if as_query {
            filter = filter.push(self.pf_btn(HV_FR_GO, t!("compare ↵").into(), true, Msg::Pf(PMsg::FilterVs)));
        }

        let body: Element<Msg> = match &fr.res {
            None => text(t!("Loading friends…")).size(14).color(col(DIM)).into(),
            Some(Err(e)) => column![text(e.clone()).font(MONO).size(12.5).color(col(RED)), self.pf_btn(HV_FR_RETRY, t!("refresh list").into(), false, Msg::Pf(PMsg::FriendsRetry))].spacing(10).into(),
            Some(Ok(f)) if f.private => {
                let (t, b) = if fr.own {
                    (t!("🔒 Your friends list is private").to_string(), t!("Make it public in Steam: Profile → Edit Profile → Privacy Settings → Friends List → Public. Then press \"refresh list\".").to_string())
                } else {
                    (t!("🔒 {name} keeps their friends list private", name = fr.name), t!("Ask them to make it public: Steam → Profile → Edit Profile → Privacy Settings → Friends List → Public. Meanwhile, paste a link to the player you want in the field above.").to_string())
                };
                column![text(t).font(UI_M).size(15).color(Color::WHITE), text(b).size(13).color(col(DIM)), self.pf_btn(HV_FR_RETRY, t!("refresh list").into(), false, Msg::Pf(PMsg::FriendsRetry))].spacing(10).into()
            }
            Some(Ok(_)) if list.is_empty() && !as_query => text(t!("Nobody found")).size(14).color(col(DIM)).into(),
            Some(Ok(_)) => column(list.iter().enumerate().map(|(i, f)| {
                let id = HV_FR_ROW + i as u32 * 2;
                let lvl: Element<Msg> = match self.pf.levels.get(&f.steamid).copied().flatten() {
                    Some((l, e)) => {
                        let c = col(level_color(l as u32));
                        crate::lobby::tip(
                            container(row![text(l.to_string()).font(MONO_B).size(11.5).color(c), text(e.to_string()).font(MONO).size(10).color(col(DIM))].spacing(5).align_y(iced::Alignment::Center))
                                .padding([2, 8])
                                .style(move |_| container::Style {
                                    border: Border { color: fade(c, 0.5), width: 1.0, radius: 999.0.into() },
                                    ..Default::default()
                                }),
                            t!("FACEIT {l} · {e} Elo", l, e),
                        )
                    }
                    None => Space::new().into(),
                };
                let r = row![
                    self.ava(&f.avatar, 36.0),
                    text(f.name.clone()).font(UI_M).size(13.5).color(Color::WHITE).wrapping(text::Wrapping::None).width(Length::Fill),
                    lvl,
                    self.pf_btn(id, t!("profile").into(), false, Msg::Pf(PMsg::FriendOpen(f.steamid.clone()))),
                    self.pf_btn(id + 1, t!("compare").into(), true, Msg::Pf(PMsg::FriendVs(f.steamid.clone()))),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center);
                container(r).padding([6, 4]).into()
            }))
            .spacing(2)
            .into(),
        };
        let list = scrollable(container(body).padding(Padding { right: 12.0, ..Padding::ZERO })).height(Length::Fill).style(crate::scroll_style);
        let side = container(column![head_row, filter, list].spacing(16)).padding(22).width(480).height(Length::Fill).style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb8(0x13, 0x13, 0x18))),
            border: Border { color: col(LINE_HI), width: 1.0, radius: 18.0.into() },
            shadow: sh(Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.6), offset: Vector::new(-12.0, 0.0), blur_radius: 50.0 }),
            ..Default::default()
        });
        let mp = self.modal_p(3);
        let back = mouse_area(container(Space::new()).width(Length::Fill).height(Length::Fill).style(move |_| crate::bg(Color::from_rgba(0.01, 0.02, 0.03, 0.6 * mp)))).on_press(Msg::Pf(PMsg::FriendsClose));
        let front = container(self.pop(3, iced::widget::opaque(side), Vector::new(40.0, 0.0))).width(Length::Fill).height(Length::Fill).align_x(iced::Alignment::End).padding(16);
        Some(stack![back, front].into())
    }
}

// ---------- canvas ----------

/// FACEIT level ring
struct Ring {
    k: f32,
    color: Color,
    level: u32,
}
impl canvas::Program<Msg> for Ring {
    type State = ();
    fn draw(&self, _: &(), r: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(r, b.size());
        let c = Point::new(b.width / 2.0, b.height / 2.0);
        let rad = b.width.min(b.height) / 2.0 - 7.0;
        f.stroke(&Path::circle(c, rad), Stroke::default().with_color(white(0.07)).with_width(8.0));
        if self.k > 0.001 {
            let start = -std::f32::consts::FRAC_PI_2;
            let arc = Path::new(|p| {
                p.arc(canvas::path::Arc { center: c, radius: rad, start_angle: iced::Radians(start), end_angle: iced::Radians(start + self.k * std::f32::consts::TAU) });
            });
            for (w, a) in [(16.0, 0.08), (12.0, 0.12)] {
                f.stroke(&arc, Stroke::default().with_color(fade(self.color, a)).with_width(w).with_line_cap(canvas::LineCap::Round));
            }
            f.stroke(&arc, Stroke::default().with_color(self.color).with_width(8.0).with_line_cap(canvas::LineCap::Round));
        }
        f.fill_text(Text {
            content: self.level.to_string(),
            position: Point::new(c.x, c.y - 6.0),
            color: Color::WHITE,
            size: 34.0.into(),
            font: HEAD,
            align_x: alignment::Horizontal::Center.into(),
            align_y: alignment::Vertical::Center,
            ..Text::default()
        });
        f.fill_text(Text {
            content: "LVL".into(),
            position: Point::new(c.x, c.y + 22.0),
            color: col(DIM),
            size: 10.0.into(),
            font: MONO,
            align_x: alignment::Horizontal::Center.into(),
            align_y: alignment::Vertical::Center,
            ..Text::default()
        });
        vec![f.into_geometry()]
    }
}

/// K/D per match: bars (wins teal, losses red), a K/D = 1 line, a hint on hover
struct Form<'a> {
    games: &'a [Game],
    grow: f32,
}
impl canvas::Program<Msg> for Form<'_> {
    type State = Option<usize>;
    fn update(&self, st: &mut Option<usize>, ev: &iced::Event, b: Rectangle, cur: mouse::Cursor) -> Option<canvas::Action<Msg>> {
        if let iced::Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) = ev {
            let n = self.games.len().max(1);
            let now = cur.position_in(b).map(|p| ((p.x / b.width * n as f32) as usize).min(n - 1));
            if now != *st {
                *st = now;
                return Some(canvas::Action::request_redraw());
            }
        }
        None
    }
    fn mouse_interaction(&self, st: &Option<usize>, _: Rectangle, _: mouse::Cursor) -> mouse::Interaction {
        if st.is_some() { mouse::Interaction::Crosshair } else { mouse::Interaction::default() }
    }
    fn draw(&self, st: &Option<usize>, r: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(r, b.size());
        let n = self.games.len();
        if n == 0 {
            return vec![f.into_geometry()];
        }
        let (w, h) = (b.width, b.height);
        let gap = 4.0;
        let max = self.games.iter().map(|g| g.kd as f32).fold(2.0f32, f32::max);
        let bw = (w - gap * (n as f32 - 1.0)) / n as f32;
        let base = h - 18.0;
        let y = |v: f32| base - v / max * (h - 30.0);
        for (i, g) in self.games.iter().enumerate() {
            let x = i as f32 * (bw + gap);
            let top = base - (base - y(g.kd as f32)) * self.grow;
            let c = if g.win { col(TEAL) } else { col(RED) };
            let hot = *st == Some(i);
            let a = if st.is_some() && !hot { 0.45 } else { 0.85 };
            let bh = (base - top).max(2.0);
            f.fill(&Path::rounded_rectangle(Point::new(x, base - bh), Size::new(bw, bh), 3.0.into()), fade(c, a));
        }
        let one = y(1.0);
        f.stroke(
            &Path::line(Point::new(0.0, one), Point::new(w, one)),
            Stroke { line_dash: LineDash { segments: &[4.0, 4.0], offset: 0 }, ..Stroke::default().with_color(white(0.35)).with_width(1.0) },
        );
        // the line's label sits on the right, on a dark plate over the bars
        f.fill(&Path::rounded_rectangle(Point::new(w - 58.0, one - 9.0), Size::new(56.0, 18.0), 5.0.into()), Color::from_rgba(0.04, 0.04, 0.06, 0.85));
        f.fill_text(Text {
            content: "K/D 1.0".into(),
            position: Point::new(w - 30.0, one),
            color: col(TEXT),
            size: 10.0.into(),
            font: MONO,
            align_x: alignment::Horizontal::Center.into(),
            align_y: alignment::Vertical::Center,
            ..Text::default()
        });
        // caption under the chart: first and last match
        let first = dd_mm(self.games[0].t);
        let last = dd_mm(self.games[n - 1].t);
        f.fill_text(Text { content: first, position: Point::new(0.0, h - 12.0), color: col(DIM), size: 10.0.into(), font: MONO, ..Text::default() });
        f.fill_text(Text {
            content: last,
            position: Point::new(w, h - 12.0),
            color: col(DIM),
            size: 10.0.into(),
            font: MONO,
            align_x: alignment::Horizontal::Right.into(),
            ..Text::default()
        });
        if let Some(i) = *st {
            let g = &self.games[i];
            let adr = g.adr.map_or(String::new(), |a| format!(" · ADR {}", a.round()));
            let label = format!("{} · {} · {}/{} · K/D {:.2}{adr}", home::map_name(&g.map), if g.win { t!("win") } else { t!("loss") }, g.k, g.d, g.kd);
            let x = (i as f32 * (bw + gap) + bw / 2.0).clamp(150.0, w - 150.0);
            f.fill(&Path::rounded_rectangle(Point::new(x - 148.0, 0.0), Size::new(296.0, 22.0), 6.0.into()), col(0x1b1b23));
            f.fill_text(Text {
                content: label,
                position: Point::new(x, 11.0),
                color: col(TEXT),
                size: 11.0.into(),
                font: MONO,
                align_x: alignment::Horizontal::Center.into(),
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }
        vec![f.into_geometry()]
    }
}
