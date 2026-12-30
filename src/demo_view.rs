// Demo tab: open a demo, pick the player and the moments to render. The match dossier lives in
// dossier.rs. The reel collects moments from several demos into one render (picks made in a demo
// you switched away from stay in the reel).
use crate::{App, H, Msg, blocking, ca, col, fade, home, mix, white};
use crate::{ACC, DIM, LINE, LINE_HI, MONO, MONO_B, RED, TEAL, TEXT, UI_M};
use clipforge_core::{archive, demofile, reel};
use clipforge_core::demo::{self, Clip, INFO_V, Parsed};
use iced::widget::{Space, column, container, mouse_area, row, space, text};
use iced::{Background, Border, Color, Element, Length, Padding, Shadow, Task, Vector, mouse};
use serde_json::Value;
use std::collections::BTreeSet;
use std::time::Instant;

const SCALE_H: f32 = 110.0;
const KINDS: [(&str, &str); 4] = [("ace", "Aces"), ("clutch", "Clutches"), ("multi", "2-4 kills"), ("skill", "Style kills")];
const EPIC: u32 = 0xff8a3d;
const SKILL: u32 = 0xb49cff;

// hover ids: H::Dm(..)
const HV_FILE: u32 = 1;
const HV_BEST: u32 = 2;
const HV_ALL: u32 = 3;
const HV_NONE: u32 = 4;
const HV_SORT: u32 = 10; // +0/+1
const HV_KIND: u32 = 20; // +0..3
const HV_PLAYER: u32 = 100; // +i
const HV_BAR: u32 = 1000; // + round
const HV_MO: u32 = 2000; // + round
const HV_RECENT: u32 = 3000; // + index in the list
const HV_SWAP: u32 = 5;
const HV_BROWSE: u32 = 6;
const HV_CLOSE: u32 = 7;
const HV_MORE: u32 = 8;
const HV_3D: u32 = 4000; // + round
const HV_ARCHIVE: u32 = 9;
const HV_REEL_ADD: u32 = 11;
const HV_REEL_CLEAR: u32 = 12;
const HV_REEL_FILE: u32 = 13;
const HV_REEL: u32 = 4000; // + 2·i: "Change", ✕
const HV_REEL_PICK: u32 = 4500; // +i
// how many recent demos show before the list is expanded
const RECENT: usize = 8;

#[derive(Debug, Clone)]
pub enum DMsg {
    Pick,
    Picked(Option<String>),
    Open(String),
    Unpacked(u64, Result<String, String>),
    Parsed(u64, Result<Box<(Parsed, Option<Value>)>, String>),
    Info(u64, String, Result<Box<Value>, String>),
    Player(String),
    Toggle(u32),
    Kind(usize),
    Sort(bool),
    Best,
    All,
    Clear,
    /// show/hide the picker for another demo while one is open
    Chooser(bool),
    /// close the demo and go back to picking one
    Close,
    Query(String),
    More,
    /// "+ moments from another demo": show/hide the list
    Adding(bool),
    /// add moments from another demo to the reel (None: pick a file)
    ReelAdd(Option<String>),
    /// remove a demo's moments from the reel
    ReelRemove(String),
    /// remove all other demos from the reel
    ReelClear,
}

pub struct DemoUi {
    req: u64,
    pub parsed: Option<Parsed>,
    /// the demo being opened right now: the previous one is no longer shown
    pub opening: Option<String>,
    /// it came packed and is being unpacked first
    pub unpacking: bool,
    pub error: Option<String>,
    fix_note: Option<String>,
    pub info: Option<Value>,
    info_busy: bool,
    pub player: Option<String>,
    picked: BTreeSet<u32>,
    filter: [bool; 4],
    by_score: bool,
    chooser: bool,
    query: String,
    all_recent: bool,
    /// wizard step (studio.rs)
    pub step: usize,
    /// reel: moments from other demos (the open demo's picks move here when the demo changes)
    pub reel: Vec<reel::Entry>,
    /// the open demo's picks were touched, so they stay in the reel when the demo changes
    touched: bool,
    adding: bool,
}

impl Default for DemoUi {
    fn default() -> Self {
        DemoUi {
            req: 0,
            parsed: None,
            opening: None,
            unpacking: false,
            error: None,
            fix_note: None,
            info: None,
            info_busy: false,
            player: None,
            picked: BTreeSet::new(),
            filter: [true; 4],
            by_score: clipforge_core::settings::legacy("cf-moment-sort").is_none_or(|s| s != "round"),
            chooser: false,
            query: String::new(),
            all_recent: false,
            step: 0,
            reel: reel::load(),
            touched: false,
            adding: false,
        }
    }
}

/// A match round from the chosen player's view: their moment in that round, if any
struct RoundView<'a> {
    round: u32,
    clip: Option<&'a Clip>,
}

impl RoundView<'_> {
    fn kind(&self) -> Option<&str> {
        self.clip.map(|c| c.kind.as_str())
    }
    fn score(&self) -> u32 {
        self.clip.map_or(0, |c| c.score)
    }
}

fn kind_idx(k: &str) -> usize {
    KINDS.iter().position(|x| x.0 == k).unwrap_or(2)
}

fn kind_color(k: &str) -> Color {
    match k {
        "ace" => col(ACC),
        "clutch" => col(TEAL),
        "skill" => col(SKILL),
        _ => col(TEXT),
    }
}

fn fmt_size(b: u64) -> String {
    if b > 1_000_000 { format!("{:.1} MB", b as f64 / 1e6) } else { format!("{:.0} KB", b as f64 / 1e3) }
}

fn same_file(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.chars().zip(b.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b) || matches!((a, b), ('/', '\\') | ('\\', '/')))
}

/// The first of the wanted players who is in the demo, otherwise the best one
fn first_player(players: &[demo::Player], wanted: &[String]) -> Option<String> {
    let found = wanted.iter().find(|id| players.iter().any(|p| p.id == **id));
    found.cloned().or_else(|| players.first().map(|p| p.id.clone()))
}

fn file_name(p: &str) -> &str {
    p.rsplit(['\\', '/']).next().unwrap_or(p)
}

impl DemoUi {
    /// How many moments go to the render: picked in the open demo plus the other demos of the reel
    pub fn picked_len(&self) -> usize {
        let mine = if self.parsed.is_some() && self.opening.is_none() { self.picked.len() } else { 0 };
        mine + self.others().len()
    }

    fn current_path(&self) -> Option<&str> {
        self.parsed.as_ref().map(|p| p.path.as_str())
    }

    /// Reel moments from other demos (not the open one)
    pub fn others(&self) -> Vec<reel::Entry> {
        let cur = self.current_path().map(str::to_lowercase);
        self.reel.iter().filter(|e| Some(e.demo.to_lowercase()) != cur).cloned().collect()
    }

    /// For the render: the parsed demo, the player and the picked rounds
    pub fn render_target(&self) -> Option<(clipforge_core::demo::Parsed, String, BTreeSet<u32>)> {
        if self.opening.is_some() || self.picked.is_empty() {
            return None;
        }
        Some((self.parsed.as_ref()?.clone(), self.player.clone()?, self.picked.clone()))
    }

    /// Picked moments of the open demo, by round
    fn mine(&self) -> Vec<&Clip> {
        if self.opening.is_some() {
            return vec![];
        }
        let mut v: Vec<&Clip> = self.my_clips().into_iter().filter(|c| self.picked.contains(&c.round)).collect();
        v.sort_by_key(|c| c.round);
        v
    }

    /// For skins: demo path, player and ticks of the picked clips
    pub fn skin_target(&self) -> Option<(String, String, Vec<(u32, u32)>)> {
        if self.opening.is_some() {
            return None;
        }
        let p = self.parsed.as_ref()?;
        let id = self.player.clone()?;
        let ranges: Vec<(u32, u32)> = self.my_clips().iter().filter(|c| self.picked.contains(&c.round)).map(|c| (c.start.max(0) as u32, c.end.max(0) as u32)).collect();
        if ranges.is_empty() {
            return None;
        }
        Some((p.path.clone(), id, ranges))
    }

    pub fn info_mut(&mut self) -> Option<&mut Value> {
        self.info.as_mut()
    }

    fn my_clips(&self) -> Vec<&Clip> {
        let (Some(p), Some(id)) = (&self.parsed, &self.player) else { return vec![] };
        p.clips.iter().filter(|c| &c.steamid == id).collect()
    }

    fn rounds(&self) -> Vec<RoundView<'_>> {
        let Some(p) = &self.parsed else { return vec![] };
        let mine = self.my_clips();
        (1..=p.max_round).map(|r| RoundView { round: r, clip: mine.iter().copied().find(|c| c.round == r) }).collect()
    }

    fn shown(&self, r: &RoundView) -> bool {
        r.kind().is_some_and(|k| self.filter[kind_idx(k)])
    }

    /// Strong moments are picked by default: aces, clutches and everything from "Top" (45 points) up
    fn best(&self) -> BTreeSet<u32> {
        self.my_clips().iter().filter(|c| c.kind == "ace" || c.kind == "clutch" || c.score >= 45).map(|c| c.round).collect()
    }
}

impl App {
    /// Dossier of the open demo, if it's parsed already
    pub(crate) fn demo_info(&self) -> Option<&Value> {
        if self.demo.opening.is_some() { None } else { self.demo.info.as_ref() }
    }

    /// The player whose moments are being picked
    pub(crate) fn demo_player(&self) -> Option<String> {
        self.demo.player.clone()
    }

    /// Open a demo: parsing runs in the background, meanwhile its name and a placeholder are shown.
    /// A packed one is unpacked first and comes back here as a .dem
    pub(crate) fn demo_open(&mut self, path: String) -> Task<Msg> {
        if !demofile::is_demo(&path) {
            return Task::none();
        }
        let packed = demofile::is_packed(&path);
        if !packed {
            self.carry(&path);
        }
        let d = &mut self.demo;
        d.req += 1;
        d.error = None;
        d.fix_note = None;
        d.adding = false;
        d.opening = Some(path.clone());
        d.unpacking = packed;
        d.chooser = false;
        d.query.clear();
        d.all_recent = false;
        let req = d.req;
        if packed {
            let cs2 = self.cs2_path();
            return Task::perform(blocking(move || demofile::open_demo(&path, cs2.as_deref())), move |r| Msg::Demo(DMsg::Unpacked(req, r)));
        }
        Task::perform(
            blocking(move || {
                // 1.5/2 s padding: the before/after settings are applied when the job is built (core::job)
                demo::parse(&path, 1.5, 2.0).map(|p| Box::new((p, demo::cached_info(&path)))).map_err(|e| demo::error_text(&path, &e))
            }),
            move |r| Msg::Demo(DMsg::Parsed(req, r)),
        )
    }

    /// Demo switch: the open demo's picks, if touched, go to the reel (replacing that demo's earlier picks)
    fn carry(&mut self, next: &str) {
        let d = &self.demo;
        let Some(p) = d.parsed.as_ref().filter(|p| !p.path.eq_ignore_ascii_case(next) && d.touched && d.opening.is_none()) else { return };
        let title = self.demo_title(&p.path);
        let map = d.info.as_ref().and_then(|i| i["map"].as_str()).map(str::to_string).unwrap_or_else(|| {
            self.arc.list.iter().find(|a| a.path.eq_ignore_ascii_case(&p.path)).map(|a| a.map().to_string()).unwrap_or_default()
        });
        let mine: Vec<reel::Entry> = d.mine().into_iter().filter_map(|c| reel::entry(p, c, &title, &map)).collect();
        let path = p.path.to_lowercase();
        let d = &mut self.demo;
        d.reel.retain(|e| e.demo.to_lowercase() != path);
        d.reel.extend(mine);
        d.touched = false;
        let _ = reel::save(&d.reel);
    }

    fn demo_failed(&mut self, e: String) -> Task<Msg> {
        self.demo.error = Some(e);
        // the CS:GO tab shows the error above its list of demos
        if self.tab == crate::tab::CSGO { Task::done(Msg::Cg(crate::csgo_view::CgMsg::Demos(true))) } else { Task::none() }
    }

    pub(crate) fn demo_update(&mut self, m: DMsg) -> Task<Msg> {
        self.now = Instant::now();
        match m {
            DMsg::Pick => {
                return Task::perform(
                    blocking(|| rfd::FileDialog::new().add_filter("CS2 demo", &demofile::EXTS).pick_file().map(|p| p.to_string_lossy().into_owned())),
                    |p| Msg::Demo(DMsg::Picked(p)),
                );
            }
            DMsg::Picked(Some(p)) | DMsg::Open(p) => return self.demo_open(p),
            DMsg::Picked(None) => {}
            DMsg::Unpacked(req, r) => {
                if req != self.demo.req {
                    return Task::none();
                }
                self.demo.opening = None;
                return match r {
                    Ok(p) => self.demo_open(p),
                    Err(e) => self.demo_failed(e),
                };
            }
            DMsg::Parsed(req, r) => {
                if req != self.demo.req {
                    return Task::none();
                }
                self.demo.opening = None;
                match r {
                    Err(e) => return self.demo_failed(e),
                    Ok(b) => {
                        let (p, cached) = *b;
                        // your own account, then the player chosen before, then your other accounts
                        let before = self.demo.player.clone().or_else(|| self.cg.pick.last().map(|p| p.clip.steamid.clone()));
                        let mut wanted = vec![self.my_steamid()];
                        wanted.extend(before);
                        wanted.extend(clipforge_core::steam::steam_ids());
                        let d = &mut self.demo;
                        d.fix_note = p.fixed.as_ref().map(|f| f.text());
                        d.player = first_player(&p.players, &wanted);
                        archive::opened(&mut self.arc.list, &p.path, p.size, p.clips.len() as u32);
                        // feats of your own accounts go to the Profile achievements
                        let (bp, bs, bc) = (p.path.clone(), p.size, p.clips.clone());
                        std::thread::spawn(move || clipforge_core::badges::record_demo(&bp, bs, &bc));
                        let path = p.path.clone();
                        // this demo had picks in the reel, they come back here
                        let low = path.to_lowercase();
                        let saved: Vec<&reel::Entry> = d.reel.iter().filter(|e| e.demo.to_lowercase() == low).collect();
                        let back = saved.first().map(|e| e.clip.steamid.clone()).filter(|id| p.players.iter().any(|x| &x.id == id));
                        let rounds: BTreeSet<u32> = saved.iter().map(|e| e.clip.round).collect();
                        d.parsed = Some(p);
                        if let Some(id) = back {
                            d.player = Some(id);
                            d.picked = rounds;
                            d.touched = true;
                        } else {
                            d.picked = d.best();
                            d.touched = false;
                        }
                        if d.reel.iter().any(|e| e.demo.to_lowercase() == low) {
                            d.reel.retain(|e| e.demo.to_lowercase() != low);
                            let _ = reel::save(&d.reel);
                        }
                        let fresh = cached.as_ref().is_some_and(|v| v["v"].as_u64() == Some(INFO_V));
                        if let Some(i) = &cached {
                            archive::set_info(&mut self.arc.list, &path, demo::summary(i));
                        }
                        let _ = archive::save(&self.arc.list);
                        self.demo.info = cached;
                        if fresh {
                            return self.dz_levels();
                        } else {
                            self.demo.info_busy = true;
                            let p2 = path.clone();
                            return Task::perform(blocking(move || demo::info(&p2).map(Box::new)), move |r| Msg::Demo(DMsg::Info(req, path.clone(), r)));
                        }
                    }
                }
            }
            DMsg::Info(req, path, r) => {
                if req != self.demo.req {
                    return Task::none();
                }
                self.demo.info_busy = false;
                // the dossier failed to parse: go on without it, Match analysis still has players and moments
                if let Ok(i) = r {
                    archive::set_info(&mut self.arc.list, &path, demo::summary(&i));
                    let _ = archive::save(&self.arc.list);
                    self.demo.info = Some(*i);
                    return self.dz_levels();
                }
            }
            DMsg::Player(id) => {
                let d = &mut self.demo;
                if d.player.as_ref() != Some(&id) {
                    d.player = Some(id);
                    d.picked = d.best();
                    d.touched = true;
                }
            }
            DMsg::Toggle(r) => {
                self.demo.touched = true;
                let p = &mut self.demo.picked;
                if !p.remove(&r) {
                    p.insert(r);
                }
            }
            DMsg::Kind(i) => self.demo.filter[i] = !self.demo.filter[i],
            DMsg::Sort(s) => self.demo.by_score = s,
            DMsg::Best => {
                self.demo.picked = self.demo.best();
                self.demo.touched = true;
            }
            DMsg::All => {
                let all: BTreeSet<u32> = self.demo.rounds().iter().filter(|r| self.demo.shown(r)).map(|r| r.round).collect();
                self.demo.picked = all;
                self.demo.touched = true;
            }
            DMsg::Clear => {
                self.demo.picked.clear();
                self.demo.touched = true;
            }
            DMsg::Chooser(on) => self.demo.chooser = on,
            DMsg::Close => {
                // a parse that's still running isn't needed anymore
                let d = &mut self.demo;
                d.req += 1;
                d.parsed = None;
                d.opening = None;
                d.info = None;
                d.info_busy = false;
                d.error = None;
                d.fix_note = None;
                d.player = None;
                d.picked.clear();
                d.chooser = false;
            }
            DMsg::Query(q) => self.demo.query = q,
            DMsg::More => self.demo.all_recent = !self.demo.all_recent,
            DMsg::Adding(on) => self.demo.adding = on,
            DMsg::ReelAdd(path) => {
                // an explicit "add from another demo": the open demo's picks go to the reel, even auto-picks
                self.demo.touched = true;
                self.demo.adding = false;
                return match path {
                    Some(p) => self.demo_open(p),
                    None => self.demo_update(DMsg::Pick),
                };
            }
            DMsg::ReelRemove(path) => {
                let low = path.to_lowercase();
                self.demo.reel.retain(|e| e.demo.to_lowercase() != low);
                let _ = reel::save(&self.demo.reel);
            }
            DMsg::ReelClear => {
                let cur = self.demo.current_path().map(str::to_lowercase);
                self.demo.reel.retain(|e| Some(e.demo.to_lowercase()) == cur);
                let _ = reel::save(&self.demo.reel);
            }
        }
        Task::none()
    }

    // ---------- view ----------

    pub(crate) fn demo_page(&self) -> Element<'_, Msg> {
        let d = &self.demo;
        let loaded = d.opening.is_none() && d.parsed.is_some();
        let step = self.wz_step();
        let mut page = column![self.rise(self.steps_bar(), self.enter(0.0))].spacing(18).max_width(1260);
        match step {
            0 => {
                page = page.push(self.rise(self.file_card(), self.enter(0.03)));
                // no open demo (or picking another one): recent ones from the archive
                if (!loaded && d.opening.is_none()) || (loaded && d.chooser) {
                    page = page.push(self.rise(self.recent_card(), self.enter(0.05)));
                }
                if loaded && (d.info.is_some() || d.info_busy) {
                    page = page.push(self.rise(self.dossier_card(), self.enter(0.06)));
                }
                if loaded {
                    page = page.push(self.rise(self.analysis_card(), self.enter(0.07)));
                }
                if loaded || !d.others().is_empty() {
                    page = page.push(self.rise(self.reel_card(), self.enter(0.09)));
                }
            }
            1 => page = page.push(self.rise(self.video_step(), self.enter(0.04))),
            5 => page = page.push(self.rise(self.skins_step(), self.enter(0.04))),
            2 => page = page.push(self.rise(self.effects_step(), self.enter(0.04))),
            3 => page = page.push(self.rise(self.camera_step(), self.enter(0.04))),
            4 => page = page.push(self.rise(self.sound_step(), self.enter(0.04))),
            6 => page = page.push(self.rise(self.render_step(), self.enter(0.04))),
            i => page = page.push(self.rise(self.step_todo(i), self.enter(0.04))),
        }
        // room at the bottom for the Back / Next bar
        container(page).padding(Padding { top: 48.0, bottom: 110.0, left: 40.0, right: 40.0 }).center_x(Length::Fill).into()
    }

    /// Map of the open demo: from the match info, otherwise from the archive
    pub(crate) fn demo_map(&self) -> String {
        let d = &self.demo;
        let Some(p) = d.parsed.as_ref() else { return String::new() };
        d.info.as_ref().and_then(|i| i["map"].as_str()).map(str::to_string).unwrap_or_else(|| {
            self.arc.list.iter().find(|a| a.path.eq_ignore_ascii_case(&p.path)).map(|a| a.map().to_string()).unwrap_or_default()
        })
    }

    /// "3D" button of an open demo's moment (in both Demo and Bodycam)
    pub(crate) fn moment_3d<'a>(&self, c: &Clip, id: H) -> Element<'a, Msg> {
        match self.s3d_target(c) {
            Some(t) => self.s3d_btn(id, t),
            None => Space::new().into(),
        }
    }

    pub(crate) fn s3d_target(&self, c: &Clip) -> Option<crate::s3d::Target> {
        let p = self.demo.parsed.as_ref()?;
        Some(crate::s3d::Target {
            demo: p.path.clone(),
            steamid: c.steamid.clone(),
            map: self.demo_map(),
            cs2: self.cs2_path().unwrap_or_default(),
            round: c.round,
            name: c.name.clone(),
            start: c.start,
            end: c.end,
            kills: c.kill_ticks.clone(),
            hlae: self.settings.paths.hlae.clone(),
            ..Default::default()
        })
    }

    /// "Whole match in 3D" button in the dossier: follows your player (the clips' player) from round one
    pub(crate) fn match_3d_btn<'a>(&self) -> Element<'a, Msg> {
        let Some(p) = self.demo.parsed.as_ref() else { return Space::new().into() };
        let t = crate::s3d::Target {
            demo: p.path.clone(),
            steamid: p.clips.first().map(|c| c.steamid.clone()).unwrap_or_default(),
            map: self.demo_map(),
            cs2: self.cs2_path().unwrap_or_default(),
            round: 1,
            name: String::new(),
            hlae: self.settings.paths.hlae.clone(),
            full: true,
            ..Default::default()
        };
        let id = H::Dm(HV_3D + 999);
        let h = self.hv(id);
        let b = container(
            row![text("3D").font(MONO_B).size(11).color(mix(col(ACC), Color::WHITE, h)), text(t!("Whole match in 3D")).font(UI_M).size(12.5).color(mix(col(TEXT), Color::WHITE, h))]
                .spacing(8)
                .align_y(iced::Alignment::Center),
        )
        .padding([6, 12])
        .style(move |_| container::Style {
            background: Some(Background::Color(mix(white(0.03), ca(ACC, 0.14), h))),
            border: Border { color: mix(col(LINE_HI), ca(ACC, 0.7), h), width: 1.0, radius: 8.0.into() },
            ..Default::default()
        });
        mouse_area(b)
            .on_press(Msg::S3d(crate::s3d::S3Msg::Open(Box::new(t))))
            .on_enter(Msg::Hover(id, true))
            .on_exit(Msg::Hover(id, false))
            .interaction(mouse::Interaction::Pointer)
            .into()
    }

    fn demo_title(&self, path: &str) -> String {
        self.arc.list.iter().find(|a| a.path.eq_ignore_ascii_case(path)).map_or_else(|| file_name(path).to_string(), |a| a.name().to_string())
    }

    fn file_card(&self) -> Element<'_, Msg> {
        let d = &self.demo;
        let loaded = d.parsed.is_some() && d.opening.is_none();
        let mut body = column![].spacing(10);
        if let Some(path) = &d.opening {
            let map = self.arc.list.iter().find(|a| a.path.eq_ignore_ascii_case(path)).map(|a| a.map().to_string()).unwrap_or_default();
            let sub = if d.unpacking { t!("unpacking...").to_string() } else if map.is_empty() { t!("opening...").to_string() } else { format!("{} · {}", home::map_name(&map), t!("opening...")) };
            let info = column![text(self.demo_title(path)).font(MONO_B).size(16).color(Color::WHITE), text(sub).font(MONO).size(12).color(col(ACC))].spacing(6);
            body = body.push(self.loaded_box(info.into(), false, true));
        } else if let Some(p) = &d.parsed {
            let mut meta = String::new();
            // the map is a label next to the title, only the score and the source here
            if let Some(i) = &d.info {
                let s = demo::summary(i);
                for part in [s.score, s.source] {
                    if !part.is_empty() {
                        meta += &format!("{part} · ");
                    }
                }
            }
            meta += &format!("{} · {} · {}", fmt_size(p.size), clipforge_core::i18n::plural(p.players.len() as u64, "{n} player", "{n} players"), clipforge_core::i18n::plural(p.clips.len() as u64, "{n} moment", "{n} moments"));
            let mut title = row![].spacing(10).align_y(iced::Alignment::Center);
            if let Some(m) = d.info.as_ref().and_then(|i| i["map"].as_str()).filter(|m| !m.is_empty()) {
                title = title.push(map_tag(m));
            }
            title = title.push(text(self.demo_title(&p.path)).font(MONO_B).size(16).color(Color::WHITE));
            let info = column![title, text(meta).font(MONO).size(12).color(col(DIM))].spacing(6);
            body = body.push(self.loaded_box(info.into(), true, false));
        } else {
            body = body.push(self.drop_zone());
        }
        if let (Some(f), true) = (&d.fix_note, loaded) {
            body = body.push(text(f.clone()).size(13).color(col(TEAL)));
        }
        if let Some(e) = &d.error {
            body = body.push(text(e.clone()).font(MONO).size(12).color(col(RED)));
        }
        let meta = if loaded { t!("loaded") } else if d.opening.is_some() && d.unpacking { t!("unpacking...") } else if d.opening.is_some() { t!("reading...") } else { t!("waiting") };
        self.card(t!("Demo file"), meta.into(), body, Length::Fill)
    }

    /// Empty Demo tab: drop a file or pick it in Explorer
    fn drop_zone(&self) -> Element<'_, Msg> {
        let h = self.hv(H::Dm(HV_FILE)).max(self.arc.drop_over as u8 as f32);
        let inner = column![
            text(t!("Drop a .dem file here")).font(UI_M).size(18).color(Color::WHITE),
            text(t!("or click to pick a file, a packed .dem.zst is fine too. Highlights are found automatically. Recent demos are below.")).size(13.5).color(col(DIM)),
        ]
        .spacing(6)
        .align_x(iced::Alignment::Center);
        let zone = container(inner).padding([24, 24]).width(Length::Fill).align_x(iced::Alignment::Center).style(move |_| container::Style {
            background: Some(Background::Color(mix(white(0.01), ca(ACC, 0.06), h))),
            border: Border { color: mix(col(LINE_HI), col(ACC), h), width: 1.0, radius: 12.0.into() },
            ..Default::default()
        });
        hoverable(zone, H::Dm(HV_FILE), Msg::Demo(DMsg::Pick))
    }

    /// Open (or opening) demo: info on the left, switch / pick a file / close on the right
    fn loaded_box<'a>(&'a self, info: Element<'a, Msg>, loaded: bool, busy: bool) -> Element<'a, Msg> {
        let chooser = self.demo.chooser;
        let mut acts = row![].spacing(8).align_y(iced::Alignment::Center);
        if !busy {
            acts = acts.push(self.chip_btn(H::Dm(HV_SWAP), if chooser { t!("Hide list") } else { t!("Another demo") }, Msg::Demo(DMsg::Chooser(!chooser))));
            acts = acts.push(self.chip_btn(H::Dm(HV_BROWSE), t!("File..."), Msg::Demo(DMsg::Pick)));
        }
        acts = acts.push(self.close_btn());
        let r = row![container(info).width(Length::Fill), acts].spacing(16).align_y(iced::Alignment::Center);
        container(r)
            .padding([18, 20])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(if loaded { ca(TEAL, 0.04) } else { ca(ACC, 0.04) })),
                border: Border { color: if loaded { fade(col(TEAL), 0.5) } else { ca(ACC, 0.5) }, width: 1.0, radius: 12.0.into() },
                ..Default::default()
            })
            .into()
    }

    fn close_btn(&self) -> Element<'_, Msg> {
        let id = H::Dm(HV_CLOSE);
        let h = self.hv(id);
        let b = container(text("✕").size(14).color(mix(col(DIM), col(RED), h))).center_x(34).center_y(34).style(move |_| container::Style {
            background: Some(Background::Color(mix(white(0.03), ca(RED, 0.08), h))),
            border: Border { color: mix(col(LINE_HI), ca(RED, 0.5), h), width: 1.0, radius: 9.0.into() },
            ..Default::default()
        });
        hoverable(b, id, Msg::Demo(DMsg::Close))
    }

    /// Recent demos from the archive, click to open. Search by title, file and map.
    fn recent_card(&self) -> Element<'_, Msg> {
        let open = self.chip_btn(H::Dm(HV_ARCHIVE), t!("Open archive"), Msg::Tab(crate::tab::ARCHIVE));
        let (meta, body) = self.recent_list(self.arc.list.clone(), |_| true, open);
        self.card(t!("Recent demos"), meta, body, Length::Fill)
    }

    /// When the match of a demo was played, as the match history shows it, with its source, score and length. None: it isn't
    /// in the history
    fn played(&self, path: &str) -> Option<(u64, &'static str, String, u64)> {
        let name = file_name(path).to_lowercase();
        let row = self.hist.rows.iter().find(|x| x.demo.and_then(|i| self.hist.replays.get(i)).is_some_and(|r| same_file(&r.path, path)));
        // the file has the name of its match
        let valve = self.hist.vm().iter().find(|v| !v.name.is_empty() && name.contains(&v.name)).map(|v| (v.started, "Valve MM", v.score.clone(), v.duration));
        let known = valve.or_else(|| self.hist.fc.iter().find(|f| !f.id.is_empty() && name.contains(&f.id.to_lowercase())).map(|f| (f.started, "FACEIT", f.score.clone(), f.finished.saturating_sub(f.started) / 1000)));
        let (at, source, score, secs) = known.or(row.map(|x| (x.t, "", String::new(), 0)))?;
        Some((row.map_or(at, |x| x.t), source, score, secs))
    }

    /// The archive together with demos from the replays folder of CS2 that weren't opened here yet. Demos of the CS:GO clip
    /// come first, then the latest. A match has the time when it was played, also for a name
    pub(crate) fn all_demos(&self) -> Vec<archive::Demo> {
        let known = |r: &&clipforge_core::replays::Replay| !self.arc.list.iter().any(|d| same_file(&d.path, &r.path));
        let fresh = self.hist.replays.iter().filter(known).map(|r| {
            let info = archive::Info { map: r.map.clone(), ..Default::default() };
            archive::Demo { path: r.path.clone(), file: file_name(&r.path).to_string(), title: String::new(), size: r.size, clips: None, info: Some(info), added_at: r.modified, opened_at: r.modified }
        });
        let mut all: Vec<archive::Demo> = self.arc.list.iter().cloned().chain(fresh).collect();
        for d in &mut all {
            let Some((at, source, score, secs)) = self.played(&d.path) else { continue };
            d.opened_at = at;
            if d.title.is_empty() { d.title = home::when(at); }
            let i = d.info.get_or_insert_default();
            if i.source.is_empty() { i.source = source.into(); }
            if i.score.is_empty() { i.score = score; }
            i.match_sec = i.match_sec.or((secs > 0).then_some(secs));
        }
        all.sort_by_key(|d| (self.cg_rounds(&d.path).is_empty() && !self.is_open(&d.path), std::cmp::Reverse(d.opened_at)));
        all
    }

    fn is_open(&self, path: &str) -> bool {
        self.demo.current_path().is_some_and(|p| same_file(p, path))
    }

    /// Score and time of the match of a demo, or its name
    pub(crate) fn match_name(&self, path: &str) -> String {
        let archived = self.arc.list.iter().find(|d| same_file(&d.path, path));
        let played = self.played(path);
        let score = archived.and_then(|d| d.info.as_ref()).map(|i| i.score.clone()).filter(|s| !s.is_empty()).or(played.as_ref().map(|p| p.2.clone())).unwrap_or_default();
        let name = archived.map(|d| d.title.clone()).filter(|t| !t.is_empty()).or(played.map(|p| home::when(p.0))).unwrap_or_else(|| file_name(path).to_string());
        if score.is_empty() { name } else { format!("{score} · {name}") }
    }

    /// Search and cards of the demos in `all` whose map passes `fits`, with a button beside the search.
    /// Demos that weren't parsed yet have no map and always pass
    pub(crate) fn recent_list<'a>(&'a self, all: Vec<archive::Demo>, fits: impl Fn(&str) -> bool, btn: Element<'a, Msg>) -> (String, Element<'a, Msg>) {
        let d = &self.demo;
        let current = d.parsed.as_ref().map(|p| p.path.to_lowercase());
        let q = d.query.trim().to_lowercase();
        let empty = all.is_empty();
        // there the open demo is marked and not left out
        let csgo = self.tab == crate::tab::CSGO;
        let list: Vec<archive::Demo> = all
            .into_iter()
            .filter(|a| (csgo || current.as_deref() != Some(a.path.to_lowercase().as_str())) && (a.map().is_empty() || fits(a.map())))
            .filter(|a| q.is_empty() || a.name().to_lowercase().contains(&q) || a.file.to_lowercase().contains(&q) || home::map_name(a.map()).to_lowercase().contains(&q))
            .collect();
        let total = list.len();
        let shown = if d.all_recent || !q.is_empty() { total } else { total.min(RECENT) };

        let mut body = column![].spacing(12);
        // the Demo tab has it in the file card
        if let Some(e) = d.error.as_ref().filter(|_| self.tab != crate::tab::DEMO) {
            body = body.push(text(e.clone()).font(MONO).size(12).color(col(RED)));
        }
        if empty {
            body = body.push(text(t!("The archive is empty for now: demos you open show up here so you can reopen them in one click.")).size(13.5).color(col(DIM))).push(btn);
            return (t!("archive is empty").into(), body.into());
        }
        body = body.push(
            row![
                container(crate::settings_view::input(t!("search: title, file or map"), &d.query, |v| Msg::Demo(DMsg::Query(v)))).width(Length::Fixed(360.0)),
                space::horizontal(),
                btn,
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center),
        );
        let cards: Vec<Element<Msg>> = list.iter().take(shown).enumerate().map(|(i, a)| self.rise_nth(self.recent_item(i, a), i)).collect();
        if cards.is_empty() {
            body = body.push(text(t!("Nothing found.")).size(13.5).color(col(DIM)));
        } else {
            body = body.push(equal_rows(cards, 4));
        }
        if q.is_empty() && total > RECENT {
            let label = if d.all_recent { t!("Collapse").to_string() } else { t!("Show all ({total})", total) };
            let id = H::Dm(HV_MORE);
            let h = self.hv(id);
            let more = container(text(label).font(MONO).size(12).color(mix(col(DIM), col(ACC), h))).center_x(Length::Fill).padding([6, 0]);
            body = body.push(hoverable(more, id, Msg::Demo(DMsg::More)));
        }
        (t!("{total} in the archive", total), body.into())
    }

    fn recent_item<'a>(&self, i: usize, a: &archive::Demo) -> Element<'a, Msg> {
        let id = H::Dm(HV_RECENT + i as u32);
        let h = self.hv(id);
        let mut top = row![].spacing(8).align_y(iced::Alignment::Center);
        if !a.map().is_empty() {
            top = top.push(map_tag(a.map()));
        }
        top = top.push(space::horizontal());
        if let Some(sc) = a.info.as_ref().map(|i| i.score.clone()).filter(|s| !s.is_empty()) {
            top = top.push(text(sc).font(MONO_B).size(12.5).color(col(ACC)));
        }
        let mut meta = Vec::new();
        if let Some(info) = &a.info {
            if !info.source.is_empty() {
                meta.push(info.source.clone());
            }
            if let Some(m) = info.match_sec.filter(|m| *m > 0) {
                meta.push(t!("{m} min", m = (m + 30) / 60));
            }
        }
        if let Some(c) = a.clips {
            meta.push(t!("{c} mom.", c));
        }
        // on the CS:GO tab: whether the demo is open and what is taken from it
        let csgo = self.tab == crate::tab::CSGO;
        let taken = if csgo { self.cg_rounds(&a.path) } else { Vec::new() };
        let open = csgo && self.demo.opening.is_none() && self.is_open(&a.path);
        let when = home::when(a.opened_at);
        let note = if !taken.is_empty() {
            text(t!("in the clip: {rounds}", rounds = taken.join(", "))).font(MONO_B).color(col(TEAL))
        } else if open {
            text(t!("open now")).font(MONO_B).color(col(ACC))
        } else {
            text(if a.title == when { String::new() } else { when }).font(MONO).color(fade(col(DIM), 0.7))
        };
        let body = column![
            top,
            text(a.name().to_string()).font(UI_M).size(14).color(mix(col(TEXT), Color::WHITE, h)).wrapping(text::Wrapping::None),
            text(meta.join(" · ")).font(MONO).size(11).color(col(DIM)).wrapping(text::Wrapping::None),
            note.size(10.5).wrapping(text::Wrapping::None),
        ]
        .spacing(6);
        let (line, back) = if !taken.is_empty() { (ca(TEAL, 0.6), ca(TEAL, 0.06)) } else if open { (ca(ACC, 0.6), ca(ACC, 0.05)) } else { (col(LINE), white(0.02)) };
        let b = container(body).padding([12, 14]).width(Length::Fill).clip(true).style(move |_| container::Style {
            background: Some(Background::Color(mix(back, ca(ACC, 0.07), h))),
            border: Border { color: mix(line, ca(ACC, 0.6), h), width: 1.0, radius: 12.0.into() },
            ..Default::default()
        });
        hoverable(b, id, if open { Msg::Cg(crate::csgo_view::CgMsg::Demos(false)) } else { Msg::Demo(DMsg::Open(a.path.clone())) })
    }

    fn analysis_card(&self) -> Element<'_, Msg> {
        let d = &self.demo;
        let Some(p) = &d.parsed else { return Space::new().into() };
        let rounds = d.rounds();
        let mut events: Vec<&RoundView> = rounds.iter().filter(|r| d.shown(r)).collect();
        if d.by_score {
            events.sort_by(|a, b| b.score().cmp(&a.score()).then(a.round.cmp(&b.round)));
        }
        let top = rounds.iter().map(|r| r.score()).max().unwrap_or(0).max(60) as f32;
        let mut stats = [0u32; 4];
        for r in &rounds {
            if let Some(k) = r.kind() {
                stats[kind_idx(k)] += 1;
            }
        }

        let mut body = column![].spacing(14);
        // the player is picked by clicking a name in the dossier; if the dossier failed, the pick is here
        let counts = demo::clip_count(&p.clips);
        let mut player_btns: Vec<Element<Msg>> = Vec::new();
        for (i, pl) in p.players.iter().enumerate() {
            let on = d.player.as_ref() == Some(&pl.id);
            let id = H::Dm(HV_PLAYER + i as u32);
            let h = if on { 0.0 } else { self.hv(id) };
            let sl = self.sel(id, on);
            let n = counts.get(&pl.id).copied().unwrap_or(0);
            let b = container(
                column![
                    text(pl.name.clone()).font(UI_M).size(13.5).color(mix(mix(col(TEXT), Color::WHITE, h), Color::WHITE, sl)).wrapping(text::Wrapping::None),
                    text(format!("{} K · {}", pl.kills, clipforge_core::i18n::plural(n as u64, "{n} clip", "{n} clips"))).font(MONO).size(10.5).color(col(DIM)),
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
            player_btns.push(hoverable(b, id, Msg::Demo(DMsg::Player(pl.id.clone()))));
        }
        // 5 per row: whole names, not cut off
        if d.info.is_none() && !d.info_busy {
            body = body.push(equal_rows(player_btns, 5));
        } else if let Some(pl) = p.players.iter().find(|x| d.player.as_ref() == Some(&x.id)) {
            body = body.push(text(t!("Moments of {name} · for someone else, click a name in the dossier", name = pl.name)).font(MONO).size(12).color(col(DIM)));
        }

        // kind filters and how many are picked
        let mut chips = row![].spacing(8).align_y(iced::Alignment::Center);
        for (i, (k, label)) in KINDS.iter().enumerate() {
            let on = d.filter[i];
            let id = H::Dm(HV_KIND + i as u32);
            let h = self.hv(id);
            let sl = self.sel(id, on);
            let c = kind_color(k);
            let fg = if on { c } else { mix(col(DIM), col(TEXT), h) };
            let b = container(row![text(clipforge_core::i18n::tr(label)).font(UI_M).size(12.5).color(fg), text(stats[i].to_string()).font(MONO_B).size(12.5).color(fg)].spacing(8))
                .padding([7, 14])
                .style(move |_| container::Style {
                    background: Some(Background::Color(mix(white(0.02 + 0.04 * h), fade(c, 0.07), sl))),
                    border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), fade(c, 0.8), sl), width: 1.0, radius: 9.0.into() },
                    ..Default::default()
                });
            chips = chips.push(hoverable(b, id, Msg::Demo(DMsg::Kind(i))));
        }
        chips = chips.push(space::horizontal());
        chips = chips.push(text(t!("{n} selected", n = d.picked.len())).font(MONO).size(12).color(col(DIM)));
        body = body.push(chips);

        if rounds.iter().any(|r| r.clip.is_some()) {
            let sort = row![
                self.seg(H::Dm(HV_SORT), t!("Best first"), d.by_score, Msg::Demo(DMsg::Sort(true))),
                self.seg(H::Dm(HV_SORT + 1), t!("By round"), !d.by_score, Msg::Demo(DMsg::Sort(false))),
            ]
            .spacing(6);
            body = body.push(
                row![
                    sort,
                    space::horizontal(),
                    self.chip_btn(H::Dm(HV_BEST), t!("✦ Best"), Msg::Demo(DMsg::Best)),
                    self.chip_btn(H::Dm(HV_ALL), t!("All shown"), Msg::Demo(DMsg::All)),
                    self.chip_btn(H::Dm(HV_NONE), t!("Clear"), Msg::Demo(DMsg::Clear)),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            );
        }

        // round scale: bar height is the moment's score
        let mut bars = row![].spacing(3).height(SCALE_H);
        for r in &rounds {
            let hit = d.shown(r);
            let picked = hit && d.picked.contains(&r.round);
            let id = H::Dm(HV_BAR + r.round);
            let h = if hit { self.hv(id) } else { 0.0 };
            let frac = if r.clip.is_some() { 0.14 + (r.score() as f32 / top) * 0.86 } else { 0.08 };
            let kind = if hit { r.kind() } else { None };
            let base = match kind {
                None => col(0x22222c),
                Some("multi") => col(0x3d3d4d),
                Some(k) => fade(kind_color(k), 0.35),
            };
            let fill_c = if picked { kind.map_or(base, kind_color) } else { mix(base, Color::WHITE, 0.18 * h) };
            let glow = if picked { fade(kind.map_or(base, kind_color), 0.5) } else { Color::TRANSPARENT };
            let fill = container(Space::new()).width(Length::Fill).height((SCALE_H - 12.0) * frac.min(1.0)).style(move |_| container::Style {
                background: Some(Background::Color(fill_c)),
                border: Border { radius: iced::border::Radius::new(2.0).top(4.0), ..Default::default() },
                shadow: crate::sh(Shadow { color: glow, offset: Vector::ZERO, blur_radius: 10.0 }),
                ..Default::default()
            });
            let bar = container(fill).width(Length::Fill).height(Length::Fill).align_y(iced::Alignment::End);
            let el: Element<Msg> = if hit { hoverable(bar, id, Msg::Demo(DMsg::Toggle(r.round))) } else { bar.into() };
            bars = bars.push(el);
        }
        let scale = container(bars).padding([6, 8]).width(Length::Fill).style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.2))),
            border: Border { radius: 12.0.into(), ..Default::default() },
            ..Default::default()
        });
        let n = rounds.len();
        let axis = row![
            text("R1").font(MONO).size(10.5).color(col(DIM)),
            space::horizontal(),
            text(format!("R{}", n / 2)).font(MONO).size(10.5).color(col(DIM)),
            space::horizontal(),
            text(format!("R{n}")).font(MONO).size(10.5).color(col(DIM)),
        ]
        .padding([0, 8]);
        body = body.push(column![scale, axis].spacing(6));

        // moment cards, 4 per row, equal height within a row
        let mut grid = column![equal_rows(events.iter().enumerate().map(|(i, ev)| self.rise_nth(self.moment(ev, top), i)).collect(), 4)];
        if events.is_empty() {
            grid = grid.push(text(t!("This player has no moments that match the filters.")).size(13.5).color(col(DIM)));
        }
        body = body.push(grid);

        self.card(t!("Match analysis"), t!("{n} events", n = events.len()), body, Length::Fill)
    }

    fn moment<'a>(&self, r: &RoundView<'a>, top: f32) -> Element<'a, Msg> {
        let c = r.clip.expect("only rounds with a moment are listed");
        let picked = self.demo.picked.contains(&r.round);
        let id = H::Dm(HV_MO + r.round);
        let h = self.hv(id);
        let (_, tier, tier_name) = demo::tier_of(c.score);
        let kc = kind_color(&c.kind);
        let lead = if c.clutch > 0 { format!("1v{}", c.clutch) } else { c.tags.first().map(|t| demo::tag_label(t)).unwrap_or_default() };
        let rest: Vec<String> = c.tags.iter().filter(|t| !demo::norm_tag(t).starts_with("clutch")).map(|t| demo::tag_label(t)).filter(|t| *t != lead).take(5).collect();

        let tag = container(text(lead).font(MONO_B).size(11).color(kc)).padding([1, 6]).style(move |_| container::Style {
            border: Border { color: fade(kc, 0.8), width: 1.0, radius: 6.0.into() },
            ..Default::default()
        });
        let (tf, tb, tbg) = match tier {
            "legend" => (col(0x07090d), col(ACC), Some(col(ACC))),
            "epic" => (col(EPIC), col(EPIC), None),
            "top" => (col(TEAL), fade(col(TEAL), 0.6), None),
            "good" => (col(TEXT), col(LINE_HI), None),
            _ => (col(DIM), col(LINE_HI), None),
        };
        let tier_el = container(text(tier_name.to_uppercase()).font(MONO_B).size(9.5).color(tf)).padding([2, 6]).style(move |_| container::Style {
            background: tbg.map(Background::Color),
            border: Border { color: tb, width: 1.0, radius: 4.0.into() },
            ..Default::default()
        });
        let score_c = match tier {
            "legend" => col(ACC),
            "epic" => col(EPIC),
            _ => col(TEXT),
        };
        let check = container(Space::new()).width(18).height(18).style(move |_| container::Style {
            background: picked.then(|| Background::Color(col(ACC))),
            border: Border { color: if picked { col(ACC) } else { col(LINE_HI) }, width: if picked { 4.0 } else { 1.0 }, radius: 9.0.into() },
            ..Default::default()
        });
        // the picked one gets a dark inner ring, like the inset shadow in Lumen
        let check: Element<Msg> = if picked {
            container(container(Space::new()).width(10).height(10).style(|_| container::Style {
                background: Some(Background::Color(col(ACC))),
                border: Border { radius: 5.0.into(), ..Default::default() },
                ..Default::default()
            }))
            .width(18)
            .height(18)
            .center(18)
            .style(|_| container::Style { background: Some(Background::Color(col(0x131318))), border: Border { color: col(ACC), width: 1.5, radius: 9.0.into() }, ..Default::default() })
            .into()
        } else {
            check.into()
        };
        let head = row![
            text(format!("R{:02}", r.round)).font(MONO).size(11.5).color(col(DIM)),
            tag,
            tier_el,
            space::horizontal(),
            text(c.score.to_string()).font(MONO_B).size(15).color(score_c),
            self.moment_3d(c, H::Dm(HV_3D + r.round)),
            check,
        ]
        .spacing(10)
        .align_y(iced::Alignment::Center);
        let meter_c = match tier {
            "legend" => col(ACC),
            "epic" => col(EPIC),
            "top" => col(TEAL),
            _ => col(DIM),
        };
        let frac = (c.score as f32 / top).min(1.0);
        let meter = container(row![
            container(Space::new()).width(Length::FillPortion((frac * 1000.0) as u16 + 1)).height(3).style(move |_| crate::bg(meter_c)),
            Space::new().width(Length::FillPortion(((1.0 - frac) * 1000.0) as u16 + 1)),
        ])
        .height(3)
        .style(|_| crate::bg(col(LINE)));
        let mut col_ = column![head, meter].spacing(7);
        if !rest.is_empty() {
            let mut tags = row![].spacing(4);
            for t in rest {
                tags = tags.push(container(text(t).font(MONO_B).size(10.5).color(col(DIM))).padding([1, 6]).style(|_| container::Style {
                    background: Some(Background::Color(white(0.04))),
                    border: Border { color: col(LINE), width: 1.0, radius: 4.0.into() },
                    ..Default::default()
                }));
            }
            col_ = col_.push(tags.wrap());
        }
        let legend = tier == "legend";
        let b = container(col_).padding([10, 12]).width(Length::Fill).style(move |_| container::Style {
            background: Some(Background::Color(if picked { ca(ACC, 0.08) } else { white(0.02 + 0.02 * h) })),
            border: Border {
                color: if picked { ca(ACC, 0.55) } else if legend { ca(ACC, 0.35) } else { mix(col(LINE), col(LINE_HI), h) },
                width: 1.0,
                radius: 12.0.into(),
            },
            ..Default::default()
        });
        hoverable(b, id, Msg::Demo(DMsg::Toggle(r.round)))
    }

    /// Reel: everything that goes to the render, by demo. The open demo is the first row, then moments
    /// picked in other demos. "+ moments from another demo" keeps the open demo's picks in the reel.
    fn reel_card(&self) -> Element<'_, Msg> {
        let d = &self.demo;
        let others = d.others();
        // by demo, in the order they were added
        let mut demos: Vec<(String, String, String, Vec<Clip>)> = Vec::new();
        for e in &others {
            match demos.iter_mut().find(|x| x.0 == e.demo) {
                Some(x) => x.3.push(e.clip.clone()),
                None => demos.push((e.demo.clone(), e.title.clone(), e.map.clone(), vec![e.clip.clone()])),
            }
        }
        let mine = d.mine();
        let total = mine.len() + others.len();
        let n_demos = demos.len() + usize::from(!mine.is_empty());
        let mut body = column![].spacing(8);

        let line = |map: &str, title: String, clips: Vec<Clip>, tail: Element<'static, Msg>, current: bool| -> Element<'static, Msg> {
            let tint = col(home::map_tint(map));
            let mut name = column![].spacing(3);
            if !map.is_empty() {
                name = name.push(text(home::map_name(map)).font(UI_M).size(13.5).color(Color::WHITE));
            }
            name = name.push(text(title).font(MONO).size(11).color(col(DIM)).wrapping(text::Wrapping::None));
            let mut tags = row![].spacing(5);
            if clips.is_empty() {
                tags = tags.push(text(t!("nothing picked")).font(MONO).size(11.5).color(col(DIM)));
            }
            for c in clips {
                let lead = if c.clutch > 0 { format!("1v{}", c.clutch) } else { c.tags.first().map(|t| demo::tag_label(t)).unwrap_or_else(|| format!("{}K", c.kills)) };
                let kc = kind_color(&c.kind);
                tags = tags.push(container(text(format!("R{:02} {lead}", c.round)).font(MONO_B).size(10.5).color(kc)).padding([2, 7]).style(move |_| container::Style {
                    background: Some(Background::Color(fade(kc, 0.08))),
                    border: Border { color: fade(kc, 0.55), width: 1.0, radius: 6.0.into() },
                    ..Default::default()
                }));
            }
            let stripe = container(Space::new()).width(3).height(Length::Fill).style(move |_| container::Style {
                background: Some(Background::Color(tint)),
                border: Border { radius: 2.0.into(), ..Default::default() },
                ..Default::default()
            });
            let r = row![
                stripe,
                container(name).width(Length::Fixed(230.0)).clip(true),
                container(tags.wrap()).width(Length::Fill),
                tail,
            ]
            .spacing(14)
            .height(Length::Shrink)
            .align_y(iced::Alignment::Center);
            container(r)
                .padding([10, 14])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(if current { ca(ACC, 0.05) } else { white(0.02) })),
                    border: Border { color: if current { ca(ACC, 0.4) } else { col(LINE) }, width: 1.0, radius: 12.0.into() },
                    ..Default::default()
                })
                .into()
        };

        if let Some(p) = d.parsed.as_ref().filter(|_| d.opening.is_none()) {
            let map = d.info.as_ref().and_then(|i| i["map"].as_str()).map(str::to_string).unwrap_or_else(|| {
                self.arc.list.iter().find(|a| a.path.eq_ignore_ascii_case(&p.path)).map(|a| a.map().to_string()).unwrap_or_default()
            });
            let badge: Element<Msg> = container(text(t!("OPEN")).font(MONO_B).size(10).color(col(ACC))).padding([3, 8]).style(|_| container::Style {
                border: Border { color: ca(ACC, 0.5), width: 1.0, radius: 6.0.into() },
                ..Default::default()
            })
            .into();
            body = body.push(line(&map, self.demo_title(&p.path), mine.iter().map(|c| (*c).clone()).collect(), badge, true));
        }
        for (i, (path, title, map, clips)) in demos.into_iter().enumerate() {
            let id = HV_REEL + 2 * i as u32;
            let x = H::Dm(id + 1);
            let h = self.hv(x);
            let del = container(text("✕").size(12).color(mix(col(DIM), col(RED), h))).center_x(30).center_y(30).style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.03), ca(RED, 0.08), h))),
                border: Border { color: mix(col(LINE_HI), ca(RED, 0.5), h), width: 1.0, radius: 8.0.into() },
                ..Default::default()
            });
            let acts: Element<Msg> = row![self.chip_btn(H::Dm(id), t!("Change"), Msg::Demo(DMsg::Open(path.clone()))), hoverable(del, x, Msg::Demo(DMsg::ReelRemove(path)))]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into();
            body = body.push(line(&map, title, clips, acts, false));
        }

        // add moments from another demo: recent ones from the archive, or a file
        let mut add = row![self.chip_btn(H::Dm(HV_REEL_ADD), if d.adding { t!("Hide") } else { t!("+ moments from another demo") }, Msg::Demo(DMsg::Adding(!d.adding)))]
            .spacing(12)
            .align_y(iced::Alignment::Center);
        add = add.push(text(t!("what you picked stays in the reel, pick more in the next demo")).font(MONO).size(11.5).color(col(DIM)));
        add = add.push(space::horizontal());
        if !others.is_empty() {
            add = add.push(self.chip_btn(H::Dm(HV_REEL_CLEAR), t!("Remove other demos"), Msg::Demo(DMsg::ReelClear)));
        }
        body = body.push(add);
        if d.adding {
            let cur = d.current_path().map(str::to_lowercase);
            let mut recent: Vec<&archive::Demo> = self.arc.list.iter().filter(|a| Some(a.path.to_lowercase()) != cur).collect();
            recent.sort_by_key(|a| std::cmp::Reverse(a.opened_at));
            let mut items: Vec<Element<Msg>> = recent
                .into_iter()
                .take(7)
                .enumerate()
                .map(|(i, a)| {
                    let id = H::Dm(HV_REEL_PICK + i as u32);
                    let h = self.hv(id);
                    let mut c = column![].spacing(3);
                    if !a.map().is_empty() {
                        c = c.push(text(home::map_name(a.map())).font(UI_M).size(13).color(col(home::map_tint(a.map()))));
                    }
                    c = c.push(text(a.name().to_string()).font(MONO).size(11).color(mix(col(DIM), col(TEXT), h)).wrapping(text::Wrapping::None));
                    let b = container(c).padding([9, 12]).width(Length::Fill).clip(true).style(move |_| container::Style {
                        background: Some(Background::Color(mix(white(0.02), ca(ACC, 0.07), h))),
                        border: Border { color: mix(col(LINE), ca(ACC, 0.6), h), width: 1.0, radius: 10.0.into() },
                        ..Default::default()
                    });
                    hoverable(b, id, Msg::Demo(DMsg::ReelAdd(Some(a.path.clone()))))
                })
                .collect();
            let id = H::Dm(HV_REEL_FILE);
            let h = self.hv(id);
            let file = container(text(t!("choose a .dem file...")).font(MONO).size(12).color(mix(col(DIM), col(ACC), h))).padding([9, 12]).width(Length::Fill).style(move |_| container::Style {
                background: Some(Background::Color(white(0.01))),
                border: Border { color: mix(col(LINE_HI), ca(ACC, 0.6), h), width: 1.0, radius: 10.0.into() },
                ..Default::default()
            });
            items.push(hoverable(file, id, Msg::Demo(DMsg::ReelAdd(None))));
            body = body.push(equal_rows(items, 4));
        }
        let meta = if total > 0 {
            t!("{clips} from {demos}, all in one render", clips = clipforge_core::i18n::plural(total as u64, "{n} clip", "{n} clips"), demos = clipforge_core::i18n::plural(n_demos as u64, "{n} demo", "{n} demos"))
        } else {
            t!("empty for now, click moments above").into()
        };
        self.card(t!("Reel"), meta, body, Length::Fill)
    }

    /// One of the "Best first / By round" pair
    fn seg<'a>(&self, id: H, label: &'a str, on: bool, msg: Msg) -> Element<'a, Msg> {
        let h = if on { 0.0 } else { self.hv(id) };
        let sl = self.sel(id, on);
        let b = container(text(label).font(MONO_B).size(12).color(mix(mix(col(DIM), col(TEXT), h), col(ACC), sl))).padding([6, 12]).style(move |_| container::Style {
            background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(ACC, 0.1), sl))),
            border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 9.0.into() },
            ..Default::default()
        });
        hoverable(b, id, msg)
    }
}

/// Map label in its color
pub(crate) fn map_tag<'a>(map: &str) -> Element<'a, Msg> {
    let tint = col(home::map_tint(map));
    container(text(home::map_name(map)).font(MONO_B).size(11).color(tint))
        .padding([2, 8])
        .style(move |_| container::Style {
            background: Some(Background::Color(fade(tint, 0.12))),
            border: Border { color: fade(tint, 0.4), width: 1.0, radius: 6.0.into() },
            ..Default::default()
        })
        .into()
}

pub(crate) fn grid(items: Vec<Element<'_, Msg>>, per: usize) -> Element<'_, Msg> {
    equal_rows(items, per)
}

/// Grid: `per` per row, equal height within a row, empty slots in an unfinished row
fn equal_rows(items: Vec<Element<'_, Msg>>, per: usize) -> Element<'_, Msg> {
    let mut rows = column![].spacing(8);
    let mut it = items.into_iter().peekable();
    while it.peek().is_some() {
        let mut chunk: Vec<Element<Msg>> = it.by_ref().take(per).collect();
        while chunk.len() < per {
            chunk.push(Space::new().into());
        }
        rows = rows.push(crate::equal::equal(chunk, 8.0));
    }
    rows.into()
}

fn hoverable<'a>(e: impl Into<Element<'a, Msg>>, id: H, msg: Msg) -> Element<'a, Msg> {
    mouse_area(e).on_press(msg).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn your_own_account_is_chosen_first() {
        let players: Vec<demo::Player> = ["best", "me", "friend"].iter().map(|id| demo::Player { id: id.to_string(), name: String::new(), kills: 1, slot: None }).collect();
        let first = |wanted: &[&str]| first_player(&players, &wanted.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert_eq!(first(&["me", "friend"]).as_deref(), Some("me"));
        // not in this demo: the one chosen before stays
        assert_eq!(first(&["", "friend", "me"]).as_deref(), Some("friend"));
        assert_eq!(first(&["nobody"]).as_deref(), Some("best"));
        assert_eq!(first_player(&[], &["me".into()]), None);
    }

    #[test]
    fn packed_demo_is_unpacked_first() {
        let mut app = App::new().0;
        app.tab = crate::tab::DEMO;
        drop(app.demo_open("C:/dl/notes.zip".into()));
        assert!(app.demo.opening.is_none());
        drop(app.demo_open("C:/dl/a.dem.zst".into()));
        assert!(app.demo.unpacking && app.demo.opening.as_deref() == Some("C:/dl/a.dem.zst"));
        let req = app.demo.req;
        drop(app.demo_update(DMsg::Unpacked(req, Ok("C:/dl/a.dem".into()))));
        assert!(!app.demo.unpacking && app.demo.opening.as_deref() == Some("C:/dl/a.dem"));
        // another demo was opened meanwhile: the old answer doesn't count
        drop(app.demo_update(DMsg::Unpacked(req, Err("late".into()))));
        assert!(app.demo.error.is_none() && app.demo.opening.is_some());
        drop(app.demo_open("C:/dl/b.dem.bz2".into()));
        drop(app.demo_update(DMsg::Unpacked(app.demo.req, Err("damaged".into()))));
        assert!(app.demo.opening.is_none() && app.demo.error.as_deref() == Some("damaged"));
    }
}
