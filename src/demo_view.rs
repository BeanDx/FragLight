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
use std::collections::{BTreeMap, BTreeSet};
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
const HV_3D: u32 = 7000; // + round
const HV_ARCHIVE: u32 = 9;
const HV_REEL_ORDER: u32 = 14;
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
    /// a moment of this demo was dragged from one place of the reel to another
    Move(String, usize, usize),
    /// the cross of a moment of this demo in the reel, by its place there
    Drop(String, usize),
    /// all moments go in the order of the match again
    ByMatch,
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
    /// picked rounds of every player of the open demo: choosing another player keeps them
    picked: BTreeMap<String, BTreeSet<u32>>,
    /// the player whose moments were picked by themselves and weren't touched since
    auto: Option<String>,
    /// the user's own order of the picked moments (player, round); empty: the order of the match
    order: Vec<(String, u32)>,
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
            picked: BTreeMap::new(),
            auto: None,
            order: vec![],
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
    /// How many different players the picked moments belong to
    pub fn players_picked(&self) -> usize {
        let (mine, others) = (self.mine(), self.others());
        mine.iter().map(|c| c.steamid.as_str()).chain(others.iter().map(|e| e.clip.steamid.as_str())).collect::<BTreeSet<_>>().len()
    }

    /// Seconds of the video, about
    pub fn picked_secs(&self, cs: &clipforge_core::clip::ClipSettings) -> f64 {
        self.mine().into_iter().chain(self.others().iter().map(|e| &e.clip)).map(|c| clipforge_core::job::seconds(c, cs)).sum()
    }

    pub fn picked_len(&self) -> usize {
        self.mine().len() + self.others().len()
    }

    fn current_path(&self) -> Option<&str> {
        self.parsed.as_ref().map(|p| p.path.as_str())
    }

    /// Reel moments from other demos (not the open one)
    pub fn others(&self) -> Vec<reel::Entry> {
        let cur = self.current_path().map(str::to_lowercase);
        self.reel.iter().filter(|e| Some(e.demo.to_lowercase()) != cur).cloned().collect()
    }

    /// For the render and the skins: the open demo and everyone whose moments are picked in it
    pub fn targets(&self) -> Option<(&Parsed, Vec<(&demo::Player, &BTreeSet<u32>)>)> {
        let p = self.parsed.as_ref().filter(|_| self.opening.is_none())?;
        let with = p.players.iter().filter(|x| self.picked_of(&x.id) > 0).filter_map(|x| Some((x, self.picked.get(&x.id)?))).collect();
        Some((p, with))
    }

    /// Picked moments of the open demo, all its players, in the order of the video
    fn mine(&self) -> Vec<&Clip> {
        let Some(p) = self.parsed.as_ref().filter(|_| self.opening.is_none()) else { return vec![] };
        let mut v: Vec<&Clip> = p.clips.iter().filter(|c| self.picked.get(&c.steamid).is_some_and(|r| r.contains(&c.round))).collect();
        v.sort_by_key(|c| (self.order.iter().position(|o| o.0 == c.steamid && o.1 == c.round).unwrap_or(usize::MAX), c.start));
        v
    }

    /// For the render: the order of the moments inside every demo
    pub fn order(&self) -> Vec<(String, String, u32)> {
        let mut v: Vec<_> = self.others().into_iter().map(|e| (e.demo, e.clip.steamid, e.clip.round)).collect();
        if let Some(p) = &self.parsed {
            v.extend(self.mine().iter().map(|c| (p.path.clone(), c.steamid.clone(), c.round)));
        }
        v
    }

    /// Puts the moments of a demo in another order: `change` gets them as they are shown.
    /// True if the saved reel has changed, the open demo isn't in it
    fn rearrange(&mut self, demo: &str, change: impl FnOnce(&mut Vec<Clip>)) -> bool {
        let id = |c: &Clip| (c.steamid.clone(), c.round);
        if self.opening.is_none() && self.current_path().is_some_and(|p| p.eq_ignore_ascii_case(demo)) {
            let mut v: Vec<Clip> = self.mine().into_iter().cloned().collect();
            change(&mut v);
            self.order = if v.is_sorted_by_key(|c| c.start) { vec![] } else { v.iter().map(id).collect() };
            self.touched = true;
            return false;
        }
        let mut v: Vec<Clip> = self.reel.iter().filter(|e| e.demo == demo).map(|e| e.clip.clone()).collect();
        change(&mut v);
        // only the places of this demo's moments are filled anew, the other demos stay where they are
        let mut own: Vec<reel::Entry> = self.reel.iter().filter(|e| e.demo == demo).cloned().collect();
        own.sort_by_key(|e| v.iter().position(|c| id(c) == id(&e.clip)));
        let mut own = own.into_iter();
        for e in self.reel.iter_mut().filter(|e| e.demo == demo) {
            if let Some(x) = own.next() {
                *e = x;
            }
        }
        true
    }

    /// Takes a moment out of the video by its place among the moments of its demo, whoever's it is.
    /// True if the saved reel has changed
    fn drop_moment(&mut self, demo: &str, i: usize) -> bool {
        if self.opening.is_none() && self.current_path().is_some_and(|p| p.eq_ignore_ascii_case(demo)) {
            let Some(c) = self.mine().get(i).map(|c| (c.steamid.clone(), c.round)) else { return false };
            if let Some(r) = self.picked.get_mut(&c.0) {
                r.remove(&c.1);
            }
            self.order.retain(|o| *o != c);
            self.auto = None;
            self.touched = true;
            return false;
        }
        let Some(at) = self.reel.iter().enumerate().filter(|(_, e)| e.demo == demo).nth(i).map(|x| x.0) else { return false };
        self.reel.remove(at);
        true
    }

    /// How many moments of a player of the open demo are picked
    fn picked_of(&self, id: &str) -> usize {
        self.mine().iter().filter(|c| c.steamid == id).count()
    }

    /// Is this round of the chosen player picked
    fn is_picked(&self, round: u32) -> bool {
        self.player.as_ref().and_then(|id| self.picked.get(id)).is_some_and(|r| r.contains(&round))
    }

    /// The user changes what is picked of the chosen player
    fn pick(&mut self, change: impl FnOnce(&mut BTreeSet<u32>)) {
        let Some(id) = self.player.clone() else { return };
        let set = self.picked.entry(id.clone()).or_default();
        change(set);
        // picked again later, a moment goes to the end and not to its old place
        self.order.retain(|o| o.0 != id || set.contains(&o.1));
        self.auto = None;
        self.touched = true;
    }

    /// The best moments of the chosen player, without the user asking for them
    fn pick_auto(&mut self) {
        let Some(id) = self.player.clone() else { return };
        self.picked.insert(id.clone(), self.best());
        self.auto = Some(id);
    }

    /// Shows the moments of another player. What is picked stays, only the automatic picks of someone
    /// who isn't you go away: they were there just because that player was shown first
    fn show_player(&mut self, id: String, own: &[String]) {
        if self.player.as_ref() == Some(&id) {
            return;
        }
        if let Some(a) = self.auto.take().filter(|a| !own.contains(a)) {
            self.order.retain(|o| o.0 != a);
            self.picked.remove(&a);
        }
        self.player = Some(id);
        if self.picked.values().all(BTreeSet::is_empty) {
            self.pick_auto();
        }
        self.touched = true;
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
                        let mut back: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
                        for e in saved.iter().filter(|e| p.players.iter().any(|x| x.id == e.clip.steamid)) {
                            back.entry(e.clip.steamid.clone()).or_default().insert(e.clip.round);
                        }
                        let order: Vec<(String, u32)> = saved.iter().map(|e| (e.clip.steamid.clone(), e.clip.round)).collect();
                        d.order = if saved.is_sorted_by_key(|e| e.clip.start) { vec![] } else { order };
                        d.parsed = Some(p);
                        d.touched = !back.is_empty();
                        d.auto = None;
                        d.picked = back;
                        if !d.touched {
                            d.pick_auto();
                        } else if !d.player.as_ref().is_some_and(|id| d.picked.contains_key(id)) {
                            d.player = d.picked.keys().next().cloned();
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
                let mut own = clipforge_core::steam::steam_ids();
                own.push(self.my_steamid());
                self.demo.show_player(id, &own);
            }
            DMsg::Toggle(r) => self.demo.pick(|p| {
                if !p.remove(&r) {
                    p.insert(r);
                }
            }),
            DMsg::Kind(i) => self.demo.filter[i] = !self.demo.filter[i],
            DMsg::Sort(s) => self.demo.by_score = s,
            DMsg::Best => {
                let best = self.demo.best();
                self.demo.pick(|p| *p = best);
            }
            DMsg::All => {
                let all: BTreeSet<u32> = self.demo.rounds().iter().filter(|r| self.demo.shown(r)).map(|r| r.round).collect();
                self.demo.pick(|p| *p = all);
            }
            DMsg::Clear => self.demo.pick(BTreeSet::clear),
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
                d.order.clear();
                d.auto = None;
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
            DMsg::Move(demo, from, to) => {
                let saved = self.demo.rearrange(&demo, |v| {
                    if from < v.len() && to < v.len() {
                        let c = v.remove(from);
                        v.insert(to, c);
                    }
                });
                if saved {
                    let _ = reel::save(&self.demo.reel);
                }
            }
            DMsg::Drop(demo, i) => {
                if self.demo.drop_moment(&demo, i) {
                    let _ = reel::save(&self.demo.reel);
                }
            }
            DMsg::ByMatch => {
                let d = &mut self.demo;
                let mut demos: Vec<String> = d.reel.iter().map(|e| e.demo.clone()).collect();
                demos.extend(d.current_path().map(str::to_string));
                let mut saved = false;
                for x in demos {
                    saved |= d.rearrange(&x, |v| v.sort_by_key(|c| c.start));
                }
                if saved {
                    let _ = reel::save(&self.demo.reel);
                }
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
        let mut page = column![].spacing(crate::stick::GAP);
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
        let bar = container(self.rise(self.steps_bar(), self.enter(0.0))).id(crate::hud_view::BAR_ID);
        let page = container(crate::stick::stick(bar, page)).max_width(1260);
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
        // whose moments are shown below, and how many of everyone's are picked already
        let counts = demo::clip_count(&p.clips);
        let mut player_btns: Vec<Element<Msg>> = Vec::new();
        for (i, pl) in p.players.iter().enumerate() {
            let on = d.player.as_ref() == Some(&pl.id);
            let id = H::Dm(HV_PLAYER + i as u32);
            let h = if on { 0.0 } else { self.hv(id) };
            let sl = self.sel(id, on);
            let n = counts.get(&pl.id).copied().unwrap_or(0);
            let mut b = row![container(
                column![
                    text(pl.name.clone()).font(UI_M).size(13.5).color(mix(mix(col(TEXT), Color::WHITE, h), Color::WHITE, sl)).wrapping(text::Wrapping::None),
                    text(format!("{} K · {}", pl.kills, clipforge_core::i18n::plural(n as u64, "{n} clip", "{n} clips"))).font(MONO).size(10.5).color(col(DIM)),
                ]
                .spacing(3),
            )
            .width(Length::Fill)
            .clip(true)]
            .spacing(8)
            .align_y(iced::Alignment::Center);
            let taken = d.picked_of(&pl.id);
            if taken > 0 {
                b = b.push(container(text(format!("✓ {taken}")).font(MONO_B).size(11.5).color(col(0x0b0a14)).wrapping(text::Wrapping::None)).padding([3, 9]).style(|_| container::Style {
                    background: Some(Background::Color(col(ACC))),
                    border: Border { radius: 999.0.into(), ..Default::default() },
                    ..Default::default()
                }));
            }
            let b = container(b).padding([8, 12]).width(Length::Fill).style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(ACC, 0.1), sl))),
                border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 12.0.into() },
                ..Default::default()
            });
            player_btns.push(hoverable(b, id, Msg::Demo(DMsg::Player(pl.id.clone()))));
        }
        // 5 per row: whole names, not cut off
        body = body.push(equal_rows(player_btns, 5));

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
        chips = chips.push(text(t!("{n} selected", n = d.player.as_ref().map_or(0, |id| d.picked_of(id)))).font(MONO).size(12).color(col(DIM)));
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
            let picked = hit && d.is_picked(r.round);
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
        let picked = self.demo.is_picked(r.round);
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

    /// Reel: everything that goes to the render, by demo, in the order of the video: moments picked in
    /// other demos, then the open one. "+ moments from another demo" keeps the open demo's picks in the reel.
    fn reel_card(&self) -> Element<'_, Msg> {
        let d = &self.demo;
        let others = d.others();
        // by demo, in the order they were added
        let mut demos: Vec<(String, String, String, Vec<(Clip, String)>)> = Vec::new();
        for e in &others {
            match demos.iter_mut().find(|x| x.0 == e.demo) {
                Some(x) => x.3.push((e.clip.clone(), e.player.clone())),
                None => demos.push((e.demo.clone(), e.title.clone(), e.map.clone(), vec![(e.clip.clone(), e.player.clone())])),
            }
        }
        let mine = d.mine();
        let total = mine.len() + others.len();
        let n_demos = demos.len() + usize::from(!mine.is_empty());
        let mut body = column![].spacing(8);

        let own = demos.iter().any(|x| !x.3.is_sorted_by_key(|c| c.0.start)) || !mine.is_sorted_by_key(|c| c.start);
        if mine.len() > 1 || demos.iter().any(|x| x.3.len() > 1) {
            let hint = text(t!("The video goes in this order. Drag a moment to change its place.")).size(12.5).color(col(DIM));
            // the height is fixed: the button comes right after a drop and must not move the tiles
            let back = own.then(|| self.chip_btn(H::Dm(HV_REEL_ORDER), t!("By the match"), Msg::Demo(DMsg::ByMatch)));
            body = body.push(row![hint, space::horizontal()].push(back).height(32).align_y(iced::Alignment::Center));
        }
        let line = |map: &str, demo: String, title: String, clips: Vec<(Clip, String)>, tail: Element<'static, Msg>, current: bool| -> Element<'static, Msg> {
            let tint = col(home::map_tint(map));
            let mut name = column![].spacing(3);
            if !map.is_empty() {
                name = name.push(text(home::map_name(map)).font(UI_M).size(13.5).color(Color::WHITE));
            }
            name = name.push(text(title).font(MONO).size(11).color(col(DIM)).wrapping(text::Wrapping::None));
            let empty = clips.is_empty();
            let mut tiles: Vec<(String, Element<'static, Msg>)> = Vec::new();
            for (c, player) in clips {
                let lead = if c.clutch > 0 { format!("1v{}", c.clutch) } else { c.tags.first().map(|t| demo::tag_label(t)).unwrap_or_else(|| format!("{}K", c.kills)) };
                let (kc, key) = (kind_color(&c.kind), format!("{} {}", c.steamid, c.round));
                let what = row![text(format!("R{:02}", c.round)).font(MONO).size(11).color(col(DIM)), text(lead).font(MONO_B).size(11).color(kc)].spacing(7);
                let who = text(player).font(UI_M).size(12.5).color(col(TEXT)).wrapping(text::Wrapping::None);
                tiles.push((key, container(column![what, who].spacing(3)).padding(Padding { top: 6.0, bottom: 6.0, left: 10.0, right: 4.0 }).max_width(170).clip(true).into()));
            }
            let tags: Element<'static, Msg> = if empty {
                text(t!("nothing picked")).font(MONO).size(11.5).color(col(DIM)).into()
            } else {
                let gone = demo.clone();
                crate::reorder::reorder(tiles, move |from, to| Msg::Demo(DMsg::Move(demo.clone(), from, to)), move |i| Msg::Demo(DMsg::Drop(gone.clone(), i))).into()
            };
            let stripe = container(Space::new()).width(3).height(Length::Fill).style(move |_| container::Style {
                background: Some(Background::Color(tint)),
                border: Border { radius: 2.0.into(), ..Default::default() },
                ..Default::default()
            });
            let r = row![
                stripe,
                container(name).width(Length::Fixed(230.0)).clip(true),
                container(tags).width(Length::Fill),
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

        // the open demo is the last one in the video too
        let open = d.parsed.as_ref().filter(|_| d.opening.is_none()).map(|p| {
            let map = d.info.as_ref().and_then(|i| i["map"].as_str()).map(str::to_string).unwrap_or_else(|| {
                self.arc.list.iter().find(|a| a.path.eq_ignore_ascii_case(&p.path)).map(|a| a.map().to_string()).unwrap_or_default()
            });
            let badge: Element<Msg> = container(text(t!("OPEN")).font(MONO_B).size(10).color(col(ACC))).padding([3, 8]).style(|_| container::Style {
                border: Border { color: ca(ACC, 0.5), width: 1.0, radius: 6.0.into() },
                ..Default::default()
            })
            .into();
            let clips: Vec<(Clip, String)> = mine.iter().map(|c| ((*c).clone(), p.players.iter().find(|x| x.id == c.steamid).map_or_else(|| c.name.clone(), |x| x.name.clone()))).collect();
            line(&map, p.path.clone(), self.demo_title(&p.path), clips, badge, true)
        });
        for (i, (path, title, map, clips)) in demos.into_iter().enumerate() {
            let id = HV_REEL + 2 * i as u32;
            let x = H::Dm(id + 1);
            let h = self.hv(x);
            let del = container(text("✕").size(12).color(mix(col(DIM), col(RED), h))).center_x(30).center_y(30).style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.03), ca(RED, 0.08), h))),
                border: Border { color: mix(col(LINE_HI), ca(RED, 0.5), h), width: 1.0, radius: 8.0.into() },
                ..Default::default()
            });
            let acts: Element<Msg> = row![self.chip_btn(H::Dm(id), t!("Change"), Msg::Demo(DMsg::Open(path.clone()))), hoverable(del, x, Msg::Demo(DMsg::ReelRemove(path.clone())))]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into();
            body = body.push(line(&map, path, title, clips, acts, false));
        }
        body = body.push(open);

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
        let meta = if total > 0 && n_demos == 1 && own {
            t!("{clips} · in your order", clips = clipforge_core::i18n::plural(total as u64, "{n} clip", "{n} clips"))
        } else if total > 0 && n_demos == 1 {
            t!("{clips} · in the order of the match", clips = clipforge_core::i18n::plural(total as u64, "{n} clip", "{n} clips"))
        } else if total > 0 {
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

/// An open demo with seven picked moments of two players, 14 seconds each
#[cfg(test)]
pub fn with_moments() -> DemoUi {
    let clip = |id: &str, round: u32, kind: &str, clutch| Clip { steamid: id.into(), round, clutch, kills: 3, start: round as i64 * 1000, end: round as i64 * 1000 + 896, kind: kind.into(), ..Default::default() };
    let mut d = DemoUi { reel: vec![], ..Default::default() };
    d.parsed = Some(Parsed {
        path: "a.dem".into(),
        players: [("1", "Harrow"), ("2", "MrBuckets")].map(|(id, name)| demo::Player { id: id.into(), name: name.into(), kills: 1, slot: Some(1) }).to_vec(),
        clips: vec![clip("1", 1, "multi", 0), clip("1", 2, "ace", 0), clip("2", 13, "clutch", 2), clip("1", 22, "multi", 0), clip("2", 25, "multi", 0), clip("2", 33, "multi", 0), clip("1", 36, "multi", 0)],
        ..Default::default()
    });
    d.picked = [("1", vec![1, 2, 22, 36]), ("2", vec![13, 25, 33])].map(|(id, r)| (id.to_string(), r.into_iter().collect())).into();
    d.player = Some("1".into());
    d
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
    fn picks_of_several_players_stay() {
        let clip = |id: &str, round: u32, kind: &str| Clip { steamid: id.into(), round, start: round as i64 * 1000, kind: kind.into(), ..Default::default() };
        let player = |id: &str| demo::Player { id: id.into(), name: id.into(), kills: 1, slot: Some(1) };
        let open = |first: &str| {
            let mut d = DemoUi { reel: vec![], ..Default::default() };
            d.parsed = Some(Parsed {
                path: "a.dem".into(),
                players: ["best", "me", "friend"].map(player).to_vec(),
                clips: vec![clip("best", 1, "ace"), clip("me", 3, "ace"), clip("me", 9, "multi"), clip("friend", 5, "clutch"), clip("friend", 3, "multi")],
                ..Default::default()
            });
            d.player = Some(first.into());
            d.pick_auto();
            d
        };
        let own = ["me".to_string()];
        let picked = |d: &DemoUi| d.mine().iter().map(|c| (c.steamid.clone(), c.round)).collect::<Vec<_>>();
        let of = |v: &[(&str, u32)]| v.iter().map(|x| (x.0.to_string(), x.1)).collect::<Vec<_>>();

        // your own best moments stay, the friend's are up to you
        let mut d = open("me");
        d.show_player("friend".into(), &own);
        assert_eq!(picked(&d), of(&[("me", 3)]));
        d.pick(|p| { p.insert(5); });
        d.show_player("me".into(), &own);
        assert_eq!(picked(&d), of(&[("me", 3), ("friend", 5)]));
        assert_eq!((d.picked_of("me"), d.picked_of("friend"), d.picked_len()), (1, 1, 2));
        // the same round of another player isn't picked with it
        d.show_player("friend".into(), &own);
        assert!(!d.is_picked(3) && d.is_picked(5));
        assert_eq!(d.targets().unwrap().1.iter().map(|t| t.0.id.as_str()).collect::<Vec<_>>(), ["me", "friend"]);

        // you aren't the one shown first: those automatic picks go away
        let mut d = open("best");
        d.show_player("friend".into(), &own);
        assert_eq!(picked(&d), of(&[("friend", 5)]));
        // unless they were changed by hand
        let mut d = open("best");
        d.pick(|p| { p.insert(1); });
        d.show_player("friend".into(), &own);
        assert_eq!(picked(&d), of(&[("best", 1)]));
    }

    #[test]
    fn moments_go_in_the_order_they_are_dragged_to() {
        let clip = |id: &str, round: u32| Clip { steamid: id.into(), round, start: round as i64 * 1000, ..Default::default() };
        let mut d = DemoUi { reel: vec![], ..Default::default() };
        d.parsed = Some(Parsed {
            path: "a.dem".into(),
            players: ["me", "friend"].map(|id| demo::Player { id: id.into(), slot: Some(1), ..Default::default() }).to_vec(),
            clips: vec![clip("me", 3), clip("me", 9), clip("friend", 5), clip("friend", 7)],
            ..Default::default()
        });
        d.player = Some("me".into());
        d.pick(|p| p.extend([3, 9]));
        d.show_player("friend".into(), &[]);
        d.pick(|p| p.extend([5]));
        let rounds = |d: &DemoUi| d.order().iter().map(|o| o.2).collect::<Vec<_>>();
        let swap = |d: &mut DemoUi, demo: &str, from: usize, to: usize| d.rearrange(demo, |v| { let c = v.remove(from); v.insert(to, c); });
        assert_eq!(rounds(&d), [3, 5, 9]);
        // the open demo isn't in the saved reel, there's nothing to write
        assert!(!swap(&mut d, "a.dem", 2, 0));
        assert_eq!(rounds(&d), [9, 3, 5]);
        // a new moment goes to the end, and so does one that is taken out and picked again
        d.pick(|p| { p.insert(7); });
        assert_eq!(rounds(&d), [9, 3, 5, 7]);
        d.show_player("me".into(), &[]);
        d.pick(|p| { p.remove(&9); });
        d.pick(|p| { p.insert(9); });
        assert_eq!(rounds(&d), [3, 5, 7, 9]);
        // dragged back into the order of the match by hand: there's no order of your own anymore
        swap(&mut d, "a.dem", 0, 1);
        assert!(!d.order.is_empty());
        swap(&mut d, "a.dem", 0, 1);
        assert!(d.order.is_empty());

        // another demo of the reel keeps its place, only its own moments move
        let e = |demo: &str, round| reel::Entry { demo: demo.into(), clip: clip("me", round), ..Default::default() };
        d.reel = vec![e("b.dem", 1), e("c.dem", 2), e("b.dem", 4)];
        swap(&mut d, "b.dem", 0, 1);
        assert_eq!(d.reel.iter().map(|e| (e.demo.as_str(), e.clip.round)).collect::<Vec<_>>(), [("b.dem", 4), ("c.dem", 2), ("b.dem", 1)]);

        // taken out by the cross: a moment of a player who isn't chosen now, then one of another demo
        d.show_player("me".into(), &[]);
        assert_eq!(rounds(&d)[3..], [3, 5, 7, 9]);
        assert!(!d.drop_moment("a.dem", 1));
        assert_eq!(rounds(&d)[3..], [3, 7, 9]);
        assert!(d.drop_moment("b.dem", 1));
        assert_eq!(d.reel.iter().map(|e| (e.demo.as_str(), e.clip.round)).collect::<Vec<_>>(), [("b.dem", 4), ("c.dem", 2)]);
        assert!(!d.drop_moment("b.dem", 5) && d.reel.len() == 2);
    }

    /// Takes a moment of the reel with the mouse and carries it to another place.
    /// CLIPFORGE_PAGE=<folder> also saves a picture of every frame
    #[test]
    fn a_moment_is_dragged_with_the_mouse() {
        use iced::advanced::renderer::Headless;
        use iced::{Point, Size, window};
        use iced_runtime::user_interface::{Cache, UserInterface};
        use std::time::Duration;
        let mut app = App::new().0;
        app.demo = with_moments();
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let (w, h) = (1300u32, 210u32);
        let size = Size::new(w as f32, h as f32);
        let out = std::env::var("CLIPFORGE_PAGE").ok();
        let (mut now, mut n, mut cache) = (Instant::now(), 0, Some(Cache::new()));
        // one frame of the window: the mouse first, then the picture
        let mut frame = |app: &mut App, at: Point, press: Option<bool>, show: bool| {
            let mut ui = UserInterface::build(app.reel_card(), size, cache.take().unwrap(), &mut r);
            let mut ev = vec![iced::Event::Mouse(mouse::Event::CursorMoved { position: at })];
            ev.extend(press.map(|p| iced::Event::Mouse(if p { mouse::Event::ButtonPressed(mouse::Button::Left) } else { mouse::Event::ButtonReleased(mouse::Button::Left) })));
            now += Duration::from_millis(16);
            ev.push(iced::Event::Window(window::Event::RedrawRequested(now)));
            let mut msgs = Vec::new();
            let (state, _) = ui.update(&ev, mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut msgs);
            let hand = match state {
                iced_runtime::user_interface::State::Updated { mouse_interaction, .. } => mouse_interaction,
                _ => mouse::Interaction::None,
            };
            if let Some(dir) = out.as_ref().filter(|_| show) {
                ui.draw(&mut r, &iced::Theme::Dark, &iced::advanced::renderer::Style { text_color: col(TEXT) }, mouse::Cursor::Available(at));
                let px = r.screenshot(Size::new(w, h), 1.0, col(crate::BG));
                ::image::RgbaImage::from_raw(w, h, px).unwrap().save(format!("{dir}/{n:03}.png")).unwrap();
                n += 1;
            }
            cache = Some(ui.into_cache());
            for m in msgs {
                if let Msg::Demo(m @ (DMsg::Move(..) | DMsg::Drop(..))) = m {
                    drop(app.demo_update(m));
                }
            }
            hand
        };
        let rounds = |app: &App| app.demo.mine().iter().map(|c| c.round).collect::<Vec<_>>();
        let first = rounds(&app);
        assert_eq!(first, [1, 2, 13, 22, 25, 33, 36]);
        // the tiles are found by the shape of the cursor over them
        let y = (60..h).step_by(6).map(|y| y as f32).find(|y| (300..w).step_by(30).any(|x| frame(&mut app, Point::new(x as f32, *y), None, false) == mouse::Interaction::Grab)).expect("tiles") + 20.0;
        let over: Vec<f32> = (200..w).step_by(5).map(|x| x as f32).filter(|x| frame(&mut app, Point::new(*x, y), None, false) == mouse::Interaction::Grab).collect();
        let (left, right) = (over[0] + 30.0, over[over.len() - 1] - 30.0);
        // a click without moving changes nothing
        frame(&mut app, Point::new(left, y), Some(true), false);
        frame(&mut app, Point::new(left, y), Some(false), false);
        assert_eq!(rounds(&app), first);
        let mut go = |app: &mut App, from: f32, to: f32| {
            frame(app, Point::new(from, y), Some(true), true);
            for i in 1..=40 {
                let k = i as f32 / 40.0;
                let hand = frame(app, Point::new(from + (to - from) * k * k * (3.0 - 2.0 * k), y + 14.0 * (k * 3.1).sin()), None, true);
                assert!(hand == mouse::Interaction::Grabbing, "{hand:?}");
            }
            for _ in 0..12 { frame(app, Point::new(to, y), None, true); }
            frame(app, Point::new(to, y), Some(false), true);
            for _ in 0..30 { frame(app, Point::new(to, y), None, true); }
        };
        go(&mut app, left, right);
        assert_eq!(rounds(&app), [2, 13, 22, 25, 33, 36, 1]);
        go(&mut app, right, left);
        assert_eq!(rounds(&app), first);
        assert!(app.demo.order.is_empty());
        // the crosses, by the shape of the cursor again: the first moment goes, and at last a lone one too
        for left in (0..first.len()).rev() {
            // the hint about dragging is gone with the last but one, so the lone tile is higher
            let y = if left == 0 { y - 40.0 } else { y };
            let x = (300..w).step_by(5).map(|x| x as f32).find(|x| frame(&mut app, Point::new(*x, y), None, false) == mouse::Interaction::Pointer).expect("a cross") + 8.0;
            for _ in 0..8 { frame(&mut app, Point::new(x, y), None, true); }
            frame(&mut app, Point::new(x, y), Some(true), true);
            frame(&mut app, Point::new(x, y), Some(false), true);
            for _ in 0..30 { frame(&mut app, Point::new(x, y), None, true); }
            assert_eq!(rounds(&app), first[first.len() - left..]);
        }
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
