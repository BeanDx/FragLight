// Highlights tab: finished clips from the output folder as tiles, with kill filter, search, sort,
// day separators and a viewer (player from player.rs, show in folder, recycle).
//
// Kept fast on hundreds of clips: the folder is read only on entering the tab and after a render,
// cached thumbnails (.clipforge_thumbs) are picked up in the same background read, ffmpeg makes the
// missing ones two at a time and only for visible tiles, and only 24 tiles show until "Show more".
use crate::{App, H, Msg, blocking, ca, col, fade, mix, white};
use crate::{ACC, DIM, HEAD, LINE, LINE_HI, MONO, MONO_B, RED, TEAL, TEXT, UI_M};
use crate::player::{self, Player};
use clipforge_core::gallery::{self, ClipFile};
use clipforge_core::util::{Local, now_ms};
use iced::widget::{Space, column, container, image, mouse_area, row, space, stack, text};
use iced::{Background, Border, Color, Element, Length, Padding, Shadow, Task, Vector, mouse, window};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

const PAGE: usize = 24;
const PER_ROW: usize = 4;
const THUMB_H: f32 = 158.0;
/// the frame in the viewer: 16:9 at its full width
const FRAME_H: f32 = 506.0;
/// how many thumbnail ffmpeg jobs run at once
const JOBS: usize = 2;

const SORTS: [&str; 5] = ["Newest", "Oldest", "Most kills", "Longest", "Largest"];
const KILLS: [(u32, &str); 5] = [(0, "All"), (2, "2K"), (3, "3K"), (4, "4K"), (5, "ACE")];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

// hover ids: H::Gl(..)
const HV_KILL: u32 = 10; // +i
const HV_SORT: u32 = 20; // +i
const HV_REFRESH: u32 = 30;
const HV_FOLDER: u32 = 31;
const HV_MORE: u32 = 32;
const HV_PREV: u32 = 40;
const HV_NEXT: u32 = 41;
const HV_PLAY: u32 = 42;
const HV_REVEAL: u32 = 43;
const HV_TRASH: u32 = 44;
const HV_CLOSE: u32 = 45;
const HV_BIG: u32 = 46;
const HV_TILE: u32 = 1000; // + index in the list

#[derive(Debug, Clone)]
pub enum GMsg {
    Load,
    Loaded(Vec<(ClipFile, Option<(String, f64)>)>),
    Thumb(String, Option<(String, f64)>),
    Sort(u8),
    Kills(u32),
    Query(String),
    More,
    Open(usize),
    Step(i32),
    /// arrow keys: another clip, or 5 seconds in the one that plays
    Arrow(i32),
    Close,
    /// full screen first, then the viewer
    Escape,
    /// start, pause or go on
    Play,
    Probed(String, Option<(std::path::PathBuf, player::Info)>),
    /// played to the end
    Ended,
    /// ffmpeg can't read the clip
    Broken,
    Full,
    Reveal,
    Folder,
    Trash,
    Trashed(String, Result<(), String>),
}

/// Clip thumbnail: the image (None if ffmpeg failed) and the duration
#[derive(Clone)]
struct Meta {
    img: Option<image::Handle>,
    dur: f64,
}

#[derive(Default)]
pub struct GlUi {
    clips: Option<Vec<ClipFile>>,
    loading: bool,
    meta: HashMap<String, Meta>,
    queue: VecDeque<String>,
    queued: std::collections::HashSet<String>,
    running: usize,
    sort: u8,
    kills: u32,
    query: String,
    shown: usize,
    /// open clip: index in the filtered list
    open: Option<usize>,
    confirm: bool,
    err: Option<String>,
    player: Option<Player>,
    /// what's in the open clip and the ffmpeg to play it with
    info: Option<(String, Option<(std::path::PathBuf, player::Info)>)>,
    /// "Play" was pressed before that was known
    want: bool,
    full: bool,
}

fn fmt_size(b: u64) -> String {
    if b > 1_000_000_000 { t!("{gb} GB", gb = format!("{:.2}", b as f64 / 1e9)) } else { t!("{mb} MB", mb = (b as f64 / 1e6).round()) }
}

fn fmt_dur(s: f64) -> String {
    if s <= 0.0 { String::new() } else { format!("{}:{:02}", (s / 60.0) as u64, (s % 60.0) as u64) }
}

/// Recording date: from the name, otherwise from the file time, as (year, month, day, hour, minute)
fn when(c: &ClipFile) -> (i64, u32, u32, u32, u32) {
    match c.date {
        Some((y, mo, d, h, mi)) => (y as i64, mo, d, h, mi),
        None => {
            let l = Local::at(c.modified);
            (l.y, l.mo, l.d, l.h, l.mi)
        }
    }
}

/// Sort key by recording date
fn stamp(c: &ClipFile) -> u64 {
    let (y, mo, d, h, mi) = when(c);
    ((((y as u64 * 13 + mo as u64) * 32 + d as u64) * 24 + h as u64) * 60 + mi as u64) * 1000 + c.modified % 1000
}

fn day_label(c: &ClipFile) -> String {
    let (y, mo, d, _, _) = when(c);
    let today = Local::at(now_ms());
    let yesterday = Local::at(now_ms().saturating_sub(86_400_000));
    if (y, mo, d) == (today.y, today.mo, today.d) {
        return t!("Today").into();
    }
    if (y, mo, d) == (yesterday.y, yesterday.mo, yesterday.d) {
        return t!("Yesterday").into();
    }
    let year = if y != today.y { format!(" {y}") } else { String::new() };
    t!("{m} {d}{year}", m = clipforge_core::i18n::tr(MONTHS[(mo.clamp(1, 12) - 1) as usize]), d, year)
}

fn title(c: &ClipFile) -> String {
    let base = if c.reel > 0 {
        clipforge_core::i18n::plural(c.reel as u64, "Reel · {n} clip", "Reel · {n} clips")
    } else if let Some(r) = c.round {
        t!("Round {r}", r)
    } else {
        c.name.rsplit_once('.').map_or(c.name.as_str(), |(s, _)| s).to_string()
    };
    let base = if clipforge_core::gallery::is_phone(&c.name) { t!("{base} · for phone", base) } else { base };
    match c.kills {
        0 => base,
        k if k >= 5 => t!("{base} · ace", base),
        k => t!("{base} · {k} kills", base, k),
    }
}

fn kill_color(k: u32) -> Color {
    match k {
        k if k >= 5 => col(0xff8a3d),
        4 => col(ACC),
        3 => col(TEAL),
        _ => col(TEXT),
    }
}

/// "4K" / "ACE" badge on the thumbnail
fn kill_badge<'a>(k: u32, big: bool) -> Element<'a, Msg> {
    let c = kill_color(k);
    let label = if k >= 5 { "ACE".to_string() } else { format!("{k}K") };
    container(text(label).font(MONO_B).size(if big { 12.5 } else { 11.0 }).color(if k >= 3 { col(0x0b0a14) } else { Color::WHITE }))
        .padding([2, 8])
        .style(move |_| container::Style {
            background: Some(Background::Color(if k >= 3 { c } else { Color::from_rgba(0.0, 0.0, 0.0, 0.6) })),
            border: Border { color: if k >= 3 { c } else { white(0.25) }, width: 1.0, radius: 6.0.into() },
            shadow: crate::sh(Shadow { color: if k >= 3 { fade(c, 0.5) } else { Color::TRANSPARENT }, offset: Vector::ZERO, blur_radius: 12.0 }),
            ..Default::default()
        })
        .into()
}

/// Dark badge over the frame (round, duration)
fn chip<'a>(s: String) -> Element<'a, Msg> {
    container(text(s).font(MONO_B).size(10.5).color(Color::WHITE))
        .padding([2, 7])
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.62))),
            border: Border { radius: 6.0.into(), ..Default::default() },
            ..Default::default()
        })
        .into()
}

/// Round "play" button: a text triangle that fades in with h
fn play_disc<'a>(size: f32, h: f32) -> Element<'a, Msg> {
    container(text("▶").size(size * 0.38).color(fade(Color::WHITE, 0.35 + 0.65 * h)))
        .center_x(size)
        .center_y(size)
        .padding(Padding { left: size * 0.08, ..Padding::ZERO })
        .style(move |_| container::Style {
            background: Some(Background::Color(mix(Color::from_rgba(0.0, 0.0, 0.0, 0.35), ca(ACC, 0.85), h))),
            border: Border { color: fade(Color::WHITE, 0.2 + 0.4 * h), width: 1.5, radius: (size / 2.0).into() },
            shadow: crate::sh(Shadow { color: ca(ACC, 0.6 * h), offset: Vector::ZERO, blur_radius: 24.0 }),
            ..Default::default()
        })
        .into()
}

fn hov<'a>(e: impl Into<Element<'a, Msg>>, id: H, msg: Msg) -> Element<'a, Msg> {
    mouse_area(e).on_press(msg).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into()
}

impl GlUi {
    /// Clips that pass the filter, in the chosen order
    fn list(&self) -> Vec<&ClipFile> {
        let Some(all) = &self.clips else { return vec![] };
        let q = self.query.trim().to_lowercase();
        let mut l: Vec<&ClipFile> = all
            .iter()
            .filter(|c| match self.kills {
                0 => true,
                5 => c.kills >= 5,
                k => c.kills == k,
            })
            .filter(|c| q.is_empty() || c.name.to_lowercase().contains(&q) || c.round.is_some_and(|r| format!("round {r}").contains(&q) || t!("round {r}", r).contains(&q)))
            .collect();
        let dur = |c: &ClipFile| self.meta.get(&c.path).map_or(0.0, |m| m.dur);
        match self.sort {
            1 => l.sort_by_key(|c| stamp(c)),
            2 => l.sort_by(|a, b| b.kills.cmp(&a.kills).then(stamp(b).cmp(&stamp(a)))),
            3 => l.sort_by(|a, b| dur(b).total_cmp(&dur(a))),
            4 => l.sort_by(|a, b| b.size.cmp(&a.size)),
            _ => l.sort_by_key(|c| std::cmp::Reverse(stamp(c))),
        }
        l
    }

    fn current(&self) -> Option<String> {
        self.open.and_then(|i| self.list().get(i).map(|c| c.path.clone()))
    }

    /// Closes the player, the clip's file is free after that
    pub(crate) fn stop(&mut self) {
        self.player = None;
        self.want = false;
    }

    /// The clip is known, start it. Without a video card or ffmpeg it opens in the system's player
    fn start(&mut self) {
        self.want = false;
        let Some(path) = self.current() else { return };
        match &self.info {
            Some((_, Some((ff, info)))) if !crate::cpu_render() => self.player = Some(Player::new(ff.clone(), path, *info)),
            _ => self.err = gallery::play(&path).err(),
        }
    }
}

/// Into full screen or back
fn screen(full: bool) -> Task<Msg> {
    window::latest().and_then(move |id| window::set_mode(id, if full { window::Mode::Fullscreen } else { window::Mode::Windowed }))
}

impl App {
    pub(crate) fn gl_open(&self) -> bool {
        self.gl.open.is_some()
    }

    /// Reread the clips folder in the background (entering the tab, after a render, "Refresh")
    pub(crate) fn gallery_load(&mut self) -> Task<Msg> {
        let out = self.settings.paths.out.clone();
        if out.is_empty() {
            self.gl.clips = Some(vec![]);
            return Task::none();
        }
        self.gl.loading = true;
        Task::perform(
            blocking(move || gallery::list_clips(&out).into_iter().map(|c| { let t = gallery::cached_thumb(&c.path); (c, t) }).collect()),
            |l| Msg::Gl(GMsg::Loaded(l)),
        )
    }

    /// Queue thumbnails for visible tiles that don't have one yet and start ffmpeg (at most JOBS)
    fn gallery_pump(&mut self) -> Task<Msg> {
        let want: Vec<String> = self.gl.list().iter().take(self.gl.shown.max(PAGE)).map(|c| c.path.clone()).collect();
        for p in want {
            if !self.gl.meta.contains_key(&p) && self.gl.queued.insert(p.clone()) {
                self.gl.queue.push_back(p);
            }
        }
        let mut tasks = Vec::new();
        while self.gl.running < JOBS {
            let Some(p) = self.gl.queue.pop_front() else { break };
            self.gl.running += 1;
            let hlae = self.settings.paths.hlae.clone();
            tasks.push(Task::perform(
                blocking(move || {
                    let t = gallery::thumb(&hlae, &p);
                    (p, t)
                }),
                |(p, t)| Msg::Gl(GMsg::Thumb(p, t)),
            ));
        }
        Task::batch(tasks)
    }

    /// Finds out what's in the open clip ahead of "Play", so that it starts at once
    fn gallery_probe(&self) -> Task<Msg> {
        let Some(path) = self.gl.current() else { return Task::none() };
        let hlae = self.settings.paths.hlae.clone();
        Task::perform(
            blocking(move || {
                let i = clipforge_core::ffmpeg::find(&hlae).and_then(|ff| player::probe(&ff, &path).map(|i| (ff, i)));
                (path, i)
            }),
            |(p, i)| Msg::Gl(GMsg::Probed(p, i)),
        )
    }

    pub(crate) fn gallery_update(&mut self, m: GMsg) -> Task<Msg> {
        self.now = Instant::now();
        let g = &mut self.gl;
        match m {
            GMsg::Load => return self.gallery_load(),
            GMsg::Loaded(l) => {
                g.loading = false;
                g.err = None;
                for (c, t) in &l {
                    if let Some((jpg, dur)) = t {
                        g.meta.insert(c.path.clone(), Meta { img: Some(image::Handle::from_path(jpg)), dur: *dur });
                    }
                }
                // clips deleted outside the app are gone, drop their thumbnails too
                let alive: std::collections::HashSet<&str> = l.iter().map(|(c, _)| c.path.as_str()).collect();
                g.meta.retain(|k, _| alive.contains(k.as_str()));
                let open = g.current();
                g.clips = Some(l.into_iter().map(|(c, _)| c).collect());
                if g.shown == 0 {
                    g.shown = PAGE;
                }
                // new clips may have moved the open one down the list
                if let Some(p) = open {
                    g.open = g.list().iter().position(|c| c.path == p);
                    if g.open.is_none() {
                        g.stop();
                    }
                }
                // dev: CLIPFORGE_GL_OPEN=N opens the viewer on clip N right away
                if let Some(n) = std::env::var("CLIPFORGE_GL_OPEN").ok().and_then(|v| v.parse().ok()).filter(|_| g.open.is_none()) {
                    g.open = Some(n);
                    // and CLIPFORGE_GL_PLAY starts it
                    g.want = std::env::var_os("CLIPFORGE_GL_PLAY").is_some();
                    return Task::batch([self.gallery_probe(), self.gallery_pump()]);
                }
                return self.gallery_pump();
            }
            GMsg::Thumb(p, t) => {
                g.running = g.running.saturating_sub(1);
                g.queued.remove(&p);
                let meta = match t {
                    Some((jpg, dur)) => Meta { img: Some(image::Handle::from_path(jpg)), dur },
                    None => Meta { img: None, dur: 0.0 },
                };
                g.meta.insert(p, meta);
                return self.gallery_pump();
            }
            GMsg::Sort(s) => {
                g.sort = s;
                g.shown = PAGE;
                return self.gallery_pump();
            }
            GMsg::Kills(k) => {
                g.kills = k;
                g.shown = PAGE;
                return self.gallery_pump();
            }
            GMsg::Query(q) => {
                g.query = q;
                g.shown = PAGE;
                return self.gallery_pump();
            }
            GMsg::More => {
                g.shown += PAGE;
                return self.gallery_pump();
            }
            GMsg::Open(i) => {
                g.stop();
                g.open = Some(i);
                g.confirm = false;
                return self.gallery_probe();
            }
            GMsg::Arrow(d) => match &g.player {
                Some(p) => p.skip(d as f64 * 5.0),
                None => return self.gallery_update(GMsg::Step(d)),
            },
            GMsg::Step(d) => {
                if let Some(i) = g.open {
                    let n = g.list().len();
                    let j = (i as i64 + d as i64).clamp(0, n.saturating_sub(1) as i64) as usize;
                    if j == i {
                        return Task::none();
                    }
                    g.stop();
                    g.open = Some(j);
                    g.confirm = false;
                    // scrolled past what's shown: load more thumbnails
                    if j + 1 >= g.shown {
                        g.shown += PAGE;
                        return Task::batch([self.gallery_probe(), self.gallery_pump()]);
                    }
                    return self.gallery_probe();
                }
            }
            GMsg::Escape if g.full => return self.gallery_update(GMsg::Full),
            GMsg::Close | GMsg::Escape => {
                g.stop();
                g.open = None;
                g.confirm = false;
                if std::mem::take(&mut g.full) {
                    return screen(false);
                }
            }
            GMsg::Play => {
                if let Some(p) = &g.player {
                    p.toggle();
                } else if g.info.as_ref().map(|i| &i.0) == g.current().as_ref() {
                    g.start();
                } else {
                    g.want = true;
                }
            }
            GMsg::Probed(path, i) => {
                if g.current().as_ref() == Some(&path) {
                    g.info = Some((path, i));
                    if g.want {
                        g.start();
                    }
                }
            }
            // only the button changes
            GMsg::Ended => {}
            GMsg::Broken => {
                g.stop();
                g.info = g.current().map(|p| (p, None));
                g.start();
                if std::mem::take(&mut g.full) {
                    return screen(false);
                }
            }
            GMsg::Full => {
                if g.player.is_some() {
                    g.full = !g.full;
                    return screen(g.full);
                }
            }
            GMsg::Reveal => {
                if let Some(c) = g.current() {
                    let _ = gallery::reveal(&c);
                }
            }
            GMsg::Folder => {
                let _ = gallery::reveal(&self.settings.paths.out);
            }
            GMsg::Trash => {
                let Some(p) = g.current() else { return Task::none() };
                // the first press asks, the second sends it to the Recycle Bin
                if !g.confirm {
                    g.confirm = true;
                    return Task::none();
                }
                g.confirm = false;
                g.stop();
                return Task::perform(blocking(move || { let r = gallery::trash(&p); (p, r) }), |(p, r)| Msg::Gl(GMsg::Trashed(p, r)));
            }
            GMsg::Trashed(p, r) => match r {
                Ok(()) => {
                    if let Some(l) = &mut g.clips {
                        l.retain(|c| c.path != p);
                    }
                    g.meta.remove(&p);
                    let n = g.list().len();
                    g.open = if n == 0 { None } else { g.open.map(|i| i.min(n - 1)) };
                    return self.gallery_probe();
                }
                Err(e) => g.err = Some(e),
            },
        }
        Task::none()
    }

    // ---------- view ----------

    pub(crate) fn gallery_page(&self) -> Element<'_, Msg> {
        let g = &self.gl;
        let all = g.clips.as_deref().unwrap_or(&[]);
        let total: u64 = all.iter().map(|c| c.size).sum();
        let meta = match &g.clips {
            None => t!("loading...").to_string(),
            Some(l) => format!("{} · {}", clipforge_core::i18n::plural(l.len() as u64, "{n} clip", "{n} clips"), fmt_size(total)),
        };
        let mut body = column![self.gallery_bar(all)].spacing(18);
        if let Some(e) = &g.err {
            body = body.push(text(e.clone()).font(MONO).size(12).color(col(RED)));
        }
        let list = g.list();
        if g.clips.as_ref().is_some_and(Vec::is_empty) {
            body = body.push(self.gallery_empty());
        } else if g.clips.is_some() && list.is_empty() {
            body = body.push(text(t!("Nothing matches the filter.")).size(13.5).color(col(DIM)));
        } else if g.clips.is_none() {
            body = body.push(self.skeleton());
        }

        // grouped by day (when sorted by date), PER_ROW tiles per row
        let by_day = g.sort <= 1;
        let shown = g.shown.max(PAGE).min(list.len());
        let mut groups: Vec<(Option<String>, Vec<usize>)> = Vec::new();
        for i in 0..shown {
            let label = by_day.then(|| day_label(list[i]));
            match groups.last_mut() {
                Some(gr) if gr.0 == label => gr.1.push(i),
                _ => groups.push((label, vec![i])),
            }
        }
        for (label, idx) in groups {
            let mut gcol = column![].spacing(12);
            if let Some(l) = label {
                let count = list.iter().filter(|c| day_label(c) == l).count();
                gcol = gcol.push(
                    row![
                        text(l).font(UI_M).size(14).color(Color::WHITE),
                        container(Space::new()).width(Length::Fill).height(1).style(|_| crate::bg(col(LINE))),
                        text(count.to_string()).font(MONO).size(11.5).color(col(DIM)),
                    ]
                    .spacing(12)
                    .align_y(iced::Alignment::Center),
                );
            }
            let tiles: Vec<Element<Msg>> = idx.iter().map(|&i| self.rise_nth(self.tile(i, list[i]), i)).collect();
            gcol = gcol.push(crate::demo_view::grid(tiles, PER_ROW));
            body = body.push(gcol);
        }
        if list.len() > shown {
            let id = H::Gl(HV_MORE);
            let h = self.hv(id);
            let more = container(text(t!("Show more · {n}", n = list.len() - shown)).font(MONO).size(12).color(mix(col(DIM), col(ACC), h)))
                .center_x(Length::Fill)
                .padding([10, 0])
                .style(move |_| container::Style {
                    background: Some(Background::Color(white(0.015 + 0.03 * h))),
                    border: Border { color: mix(col(LINE), ca(ACC, 0.5), h), width: 1.0, radius: 10.0.into() },
                    ..Default::default()
                });
            body = body.push(hov(more, id, Msg::Gl(GMsg::More)));
        }
        let page = column![self.rise(self.card(t!("Highlights"), meta, body, Length::Fill), self.enter(0.0))].max_width(1260);
        container(page).padding(Padding { top: 48.0, bottom: 48.0, left: 40.0, right: 40.0 }).center_x(Length::Fill).into()
    }

    /// Kill filter, search, sort, "Refresh", "Folder"
    fn gallery_bar(&self, all: &[ClipFile]) -> Element<'_, Msg> {
        let g = &self.gl;
        let mut counts = [0usize; 6];
        for c in all {
            counts[c.kills.min(5) as usize] += 1;
        }
        let pill = |id: H, label: String, n: Option<usize>, on: bool, msg: Msg| -> Element<'_, Msg> {
            let h = if on { 0.0 } else { self.hv(id) };
            let sl = self.sel(id, on);
            let fg = mix(mix(col(DIM), col(TEXT), h), col(ACC), sl);
            let mut r = row![text(label).font(MONO_B).size(12).color(fg)].spacing(6);
            if let Some(n) = n {
                r = r.push(text(n.to_string()).font(MONO).size(11).color(fade(fg, 0.7)));
            }
            let b = container(r).padding([6, 12]).style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(ACC, 0.1), sl))),
                border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 9.0.into() },
                ..Default::default()
            });
            hov(b, id, msg)
        };
        let mut kills = row![].spacing(6);
        for (i, (k, l)) in KILLS.iter().enumerate() {
            let n = if *k == 0 { all.len() } else { counts[*k as usize] };
            kills = kills.push(pill(H::Gl(HV_KILL + i as u32), clipforge_core::i18n::tr(l).to_string(), Some(n), g.kills == *k, Msg::Gl(GMsg::Kills(*k))));
        }
        let mut sorts = row![].spacing(6);
        for (i, l) in SORTS.iter().enumerate() {
            sorts = sorts.push(pill(H::Gl(HV_SORT + i as u32), clipforge_core::i18n::tr(l).to_string(), None, g.sort as usize == i, Msg::Gl(GMsg::Sort(i as u8))));
        }
        let top = row![
            kills,
            space::horizontal(),
            container(crate::settings_view::input(t!("search: round 15, 2026-10-31..."), &g.query, |v| Msg::Gl(GMsg::Query(v)))).width(Length::Fixed(280.0)),
        ]
        .spacing(10)
        .align_y(iced::Alignment::Center);
        let bottom = row![
            sorts,
            space::horizontal(),
            self.chip_btn(H::Gl(HV_REFRESH), if g.loading { t!("Reading...") } else { t!("Refresh") }, Msg::Gl(GMsg::Load)),
            self.chip_btn(H::Gl(HV_FOLDER), t!("Folder"), Msg::Gl(GMsg::Folder)),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);
        column![top, bottom].spacing(10).into()
    }

    fn gallery_empty(&self) -> Element<'_, Msg> {
        let out = &self.settings.paths.out;
        let sub = if out.is_empty() {
            t!("Set a highlights folder in Settings and finished videos from it will show up here as tiles.").to_string()
        } else {
            t!("Render a clip on the Demo tab and finished videos from {out} will show up here as tiles.", out)
        };
        container(
            column![
                play_disc(54.0, 0.6),
                text(t!("Your highlights will show up here")).font(UI_M).size(17).color(Color::WHITE),
                text(sub).size(13.5).color(col(DIM)).align_x(iced::Alignment::Center),
                self.chip_btn(H::Gl(HV_MORE), t!("Go to Demo"), Msg::Tab(crate::tab::DEMO)),
            ]
            .spacing(12)
            .align_x(iced::Alignment::Center),
        )
        .padding([36, 24])
        .width(Length::Fill)
        .center_x(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(white(0.01))),
            border: Border { color: col(LINE_HI), width: 1.0, radius: 14.0.into() },
            ..Default::default()
        })
        .into()
    }

    /// Placeholder while the folder is being read
    fn skeleton(&self) -> Element<'_, Msg> {
        let tiles: Vec<Element<Msg>> = (0..PER_ROW)
            .map(|_| {
                column![
                    container(Space::new()).width(Length::Fill).height(THUMB_H).style(|_| container::Style {
                        background: Some(Background::Color(white(0.03))),
                        border: Border { radius: 12.0.into(), ..Default::default() },
                        ..Default::default()
                    }),
                    container(Space::new()).width(140).height(10).style(|_| container::Style {
                        background: Some(Background::Color(white(0.04))),
                        border: Border { radius: 5.0.into(), ..Default::default() },
                        ..Default::default()
                    }),
                ]
                .spacing(12)
                .into()
            })
            .collect();
        crate::demo_view::grid(tiles, PER_ROW)
    }

    /// Clip frame: image, bottom shade, badges and the "play" button
    fn frame_of<'a>(&self, c: &ClipFile, h: f32, height: f32, big: bool) -> Element<'a, Msg> {
        let m = self.gl.meta.get(&c.path);
        let pic: Element<Msg> = match m.and_then(|m| m.img.clone()) {
            Some(img) => image(img).width(Length::Fill).height(Length::Fill).content_fit(if big { iced::ContentFit::Contain } else { iced::ContentFit::Cover }).into(),
            None => {
                let failed = m.is_some();
                container(text(if failed { t!("no preview") } else { "" }).font(MONO).size(11).color(col(DIM)))
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                    .style(|_| container::Style { background: Some(Background::Color(white(0.035))), ..Default::default() })
                    .into()
            }
        };
        // bottom shadow so the badges read on a bright frame
        let shade = container(Space::new()).width(Length::Fill).height(Length::Fill).style(move |_| container::Style {
            background: Some(Background::Gradient(iced::Gradient::Linear(
                iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI))
                    .add_stop(0.0, Color::TRANSPARENT)
                    .add_stop(0.55, Color::TRANSPARENT)
                    .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.55 + 0.15 * h)),
            ))),
            ..Default::default()
        });
        let mut top = row![].spacing(6);
        if c.kills > 0 {
            top = top.push(kill_badge(c.kills, big));
        }
        top = top.push(space::horizontal());
        if let Some(r) = c.round {
            top = top.push(chip(format!("R{r:02}")));
        }
        let mut bottom = row![space::horizontal()];
        if let Some(d) = m.map(|m| m.dur).filter(|d| *d > 0.0) {
            bottom = bottom.push(chip(fmt_dur(d)));
        }
        let pad = if big { 14 } else { 9 };
        let s = stack![
            pic,
            shade,
            container(column![top, space::vertical(), bottom]).padding(pad).width(Length::Fill).height(Length::Fill),
            container(play_disc(if big { 76.0 } else { 46.0 }, h)).center_x(Length::Fill).center_y(Length::Fill),
        ];
        container(s)
            .width(Length::Fill)
            .height(height)
            .clip(true)
            .style(move |_| container::Style {
                background: Some(Background::Color(col(0x0d0d12))),
                border: Border { color: Color::TRANSPARENT, width: 0.0, radius: 12.0.into() },
                ..Default::default()
            })
            .into()
    }

    fn tile<'a>(&self, i: usize, c: &ClipFile) -> Element<'a, Msg> {
        let id = H::Gl(HV_TILE + i as u32);
        let h = self.hv(id);
        let (_, _, _, hh, mi) = when(c);
        let info = column![
            text(title(c)).font(UI_M).size(13.5).color(mix(col(TEXT), Color::WHITE, h)).wrapping(text::Wrapping::None),
            text(format!("{hh:02}:{mi:02} · {}", fmt_size(c.size))).font(MONO).size(11).color(col(DIM)),
        ]
        .spacing(4);
        let b = container(column![self.frame_of(c, h, THUMB_H, false), container(info).padding([0, 4]).clip(true)].spacing(10))
            .padding(6)
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.015), ca(ACC, 0.06), h))),
                border: Border { color: mix(col(LINE), ca(ACC, 0.55), h), width: 1.0, radius: 16.0.into() },
                shadow: crate::sh(Shadow { color: ca(ACC, 0.22 * h), offset: Vector::new(0.0, 8.0 * h), blur_radius: 26.0 * h }),
                ..Default::default()
            });
        hov(b, id, Msg::Gl(GMsg::Open(i)))
    }

    /// Clip viewer over everything: big frame, arrows, "Play", "Show in folder", "Recycle"
    pub(crate) fn gallery_modal(&self) -> Option<Element<'_, Msg>> {
        let g = &self.gl;
        let i = g.open?;
        let list = g.list();
        let c = *list.get(i)?;
        let n = list.len();
        let (y, mo, d, hh, mi) = when(c);
        let dur = g.meta.get(&c.path).map(|m| fmt_dur(m.dur)).filter(|s| !s.is_empty());
        let mut sub = format!("{}, {hh:02}:{mi:02} · {}", t!("{m} {d}{year}", m = clipforge_core::i18n::tr(MONTHS[(mo.clamp(1, 12) - 1) as usize]), d, year = format!(" {y}")), fmt_size(c.size));
        if let Some(dd) = dur {
            sub += &format!(" · {dd}");
        }
        let mut head = row![].spacing(10).align_y(iced::Alignment::Center);
        if c.kills > 0 {
            head = head.push(kill_badge(c.kills, true));
        }
        head = head.push(text(title(c)).font(HEAD).size(18).color(Color::WHITE));
        head = head.push(text(sub).font(MONO).size(11.5).color(col(DIM)));
        head = head.push(space::horizontal());
        head = head.push(text(format!("{} / {n}", i + 1)).font(MONO_B).size(12).color(col(DIM)));

        let arrow = |id: u32, label: &'static str, on: bool, msg: Msg| -> Element<'_, Msg> {
            let hid = H::Gl(id);
            let h = if on { self.hv(hid) } else { 0.0 };
            let sl = self.sel(hid, on);
            let b = container(text(label).size(22).color(mix(fade(col(DIM), 0.3), mix(col(TEXT), Color::WHITE, h), sl)))
                .center_x(46)
                .center_y(46)
                .style(move |_| container::Style {
                    background: Some(Background::Color(mix(Color::from_rgba(0.0, 0.0, 0.0, 0.3), mix(Color::from_rgba(0.0, 0.0, 0.0, 0.5), ca(ACC, 0.7), h), sl))),
                    border: Border { color: white(0.15), width: 1.0, radius: 23.0.into() },
                    ..Default::default()
                });
            if on { hov(b, hid, msg) } else { b.into() }
        };
        let playing = g.player.as_ref().is_some_and(Player::playing);
        let screen = g.player.as_ref().map(|p| {
            // the thumbnail stays under the picture until the first frame is there
            let still: Element<Msg> = match g.meta.get(&c.path).and_then(|m| m.img.clone()).filter(|_| !g.full) {
                Some(img) => image(img).width(Length::Fill).height(Length::Fill).content_fit(iced::ContentFit::Contain).into(),
                None => Space::new().width(Length::Fill).height(Length::Fill).into(),
            };
            let height = if g.full { Length::Fill } else { Length::Fixed(FRAME_H) };
            container(stack![still, player::video(&p.sh), player::controls(&p.sh, g.full)]).width(Length::Fill).height(height).style(|_| crate::bg(Color::BLACK))
        });
        let screen = match screen {
            Some(s) if g.full => return Some(iced::widget::opaque(s)),
            s => s,
        };
        let bh = self.hv(H::Gl(HV_BIG));
        let big: Element<Msg> = match screen {
            Some(s) => s.into(),
            None => hov(self.frame_of(c, bh, FRAME_H, true), H::Gl(HV_BIG), Msg::Gl(GMsg::Play)),
        };
        let arrows = (!playing).then(|| {
            container(row![arrow(HV_PREV, "‹", i > 0, Msg::Gl(GMsg::Step(-1))), space::horizontal(), arrow(HV_NEXT, "›", i + 1 < n, Msg::Gl(GMsg::Step(1)))].align_y(iced::Alignment::Center))
                .padding([0, 14])
                .width(Length::Fill)
                .height(Length::Fill)
                .center_y(Length::Fill)
        });
        let stage = stack![big].push(arrows);

        let btn = |id: u32, label: String, kind: u8, msg: Msg| -> Element<'_, Msg> {
            let hid = H::Gl(id);
            let h = self.hv(hid);
            // 0 main, 1 plain, 2 delete
            let (fg, bg, br) = match kind {
                0 => (col(0x0b0a14), None, Color::TRANSPARENT),
                2 => (mix(col(RED), Color::WHITE, h * 0.3), Some(Background::Color(ca(RED, 0.08 + 0.1 * h))), ca(RED, 0.45 + 0.3 * h)),
                _ => (mix(col(TEXT), Color::WHITE, h), Some(Background::Color(white(0.03 + 0.04 * h))), col(LINE_HI)),
            };
            let b = container(text(label).font(UI_M).size(13.5).color(fg)).padding([9, 18]).style(move |_| container::Style {
                background: if kind == 0 { Some(crate::grad(1.0 - 0.1 * h)) } else { bg },
                border: Border { color: br, width: 1.0, radius: 10.0.into() },
                ..Default::default()
            });
            hov(b, hid, msg)
        };
        let acts = row![
            text(c.name.clone()).font(MONO).size(11).color(col(DIM)).wrapping(text::Wrapping::None),
            space::horizontal(),
            btn(HV_PLAY, if playing { t!("Pause").into() } else { t!("▶ Play").into() }, 0, Msg::Gl(GMsg::Play)),
            btn(HV_REVEAL, t!("Show in folder").into(), 1, Msg::Gl(GMsg::Reveal)),
            btn(HV_TRASH, if g.confirm { t!("Really move to Recycle Bin?").into() } else { t!("Move to Recycle Bin").into() }, 2, Msg::Gl(GMsg::Trash)),
            btn(HV_CLOSE, t!("Close").into(), 1, Msg::Gl(GMsg::Close)),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);
        let hint = if g.player.is_some() {
            t!("Space pause · ← → 5 seconds · F full screen · Esc close")
        } else {
            t!("← → next clips · Esc close · click the frame to play")
        };
        let hint = text(hint).font(MONO).size(10.5).color(fade(col(DIM), 0.7));
        let boxed = container(column![head, stage, acts, hint].spacing(14)).padding(20).width(Length::Fill).max_width(940).style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb8(0x13, 0x13, 0x18))),
            border: Border { color: col(LINE_HI), width: 1.0, radius: 18.0.into() },
            shadow: crate::sh(Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.6), offset: Vector::new(0.0, 24.0), blur_radius: 60.0 }),
            ..Default::default()
        });
        let mp = self.modal_p(2);
        let back = mouse_area(container(Space::new()).width(Length::Fill).height(Length::Fill).style(move |_| crate::bg(Color::from_rgba(0.01, 0.02, 0.03, 0.78 * mp)))).on_press(Msg::Gl(GMsg::Close));
        let front = container(self.pop(2, iced::widget::opaque(boxed), Vector::new(0.0, 18.0))).width(Length::Fill).height(Length::Fill).center_x(Length::Fill).center_y(Length::Fill).padding(24);
        Some(stack![back, front].into())
    }
}
