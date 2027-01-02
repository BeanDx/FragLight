// "Skins" step of the Demo wizard: which weapons the player holds in the picked clips (demo parse,
// core::skins), the skin catalog with images, and the skin picker.
// The choice is stored per demo and player (core::skincat); skins are swapped at render time.
// The CS:GO tab shows the same list, with a replacement for every skin that CS:GO doesn't have.
use crate::{App, H, Msg, blocking, ca, col, fade, mix, white};
use crate::{ACC, DIM, LINE, LINE_HI, MONO, MONO_B, TEXT, UI_M, WARN};
use crate::studio::CMsg;
use clipforge_core::csgo::looks;
use clipforge_core::i18n::tr;
use clipforge_core::skincat::{self, Catalog, Choice, Chosen, Skin};
use clipforge_core::skins::{Item, Scan};
use iced::widget::{Space, column, container, image, mouse_area, opaque, row, scrollable, slider, space, text, text_input};
use iced::{Background, Border, Color, Element, Length, Padding, Shadow, Task, Vector, mouse};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

// hover ids: H::Sk(..)
const HV_ROW: u32 = 0; // + row*4 + button
const HV_MODEL: u32 = 1000; // +i
const HV_CARD: u32 = 2000; // +i
const HV_KEEP: u32 = 900;
const HV_APPLY: u32 = 901;
const HV_X: u32 = 902;
const HV_SCAN: u32 = 903;
const HV_ALL: u32 = 904;
const HV_ALL_SKINS: u32 = 905;
const HV_TGT: u32 = 3000; // +i
const HV_ACTOR: u32 = 910; // +i
const HV_LOOK: u32 = 920; // +i

/// Who gets another model: id, name, what it means
const WHO: [(&str, &str, &str); 4] = [
    ("none", "As in demo", "Everyone looks the way they did in the match"),
    ("enemies", "Enemies", "Everyone who plays against the player of the moment"),
    ("mates", "Teammates", "The player's own team"),
    ("all", "Everyone", "Both teams"),
];
/// The models: id, name, what it is, a word for the summary
const LOOKS: [(&str, &str, &str, &str); 5] = [
    ("wheelchair", "In a wheelchair", "the wheels turn, and it falls together with the body", "wheelchairs"),
    ("bike", "On a kids' bike", "knees by the ears, the pedals turn", "on bikes"),
    ("fat", "Mega fat", "a belly the size of a barrel", "fat ones"),
    ("thin", "Skinny", "skin and bones", "skinny ones"),
    ("mix", "All of them", "a different one for each player", "all kinds"),
];
static LOOK_PICS: LazyLock<Vec<image::Handle>> = LazyLock::new(|| {
    let files: [&'static [u8]; 5] = [
        include_bytes!("../assets/actor_wheelchair.jpg"),
        include_bytes!("../assets/actor_bike.jpg"),
        include_bytes!("../assets/actor_fat.jpg"),
        include_bytes!("../assets/actor_thin.jpg"),
        include_bytes!("../assets/actor_mix.jpg"),
    ];
    files.into_iter().map(image::Handle::from_bytes).collect()
});

pub(crate) fn look_sum(id: &str) -> &'static str {
    tr(LOOKS.iter().find(|l| l.0 == id).unwrap_or(&LOOKS[0]).3)
}

/// What the picker is changing
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Weapon(u16),
    Knife,
    Gloves,
}

#[derive(Debug, Clone)]
pub enum SkMsg {
    Catalog(Result<Arc<Catalog>, String>),
    Scan,
    Scanned(String, Result<Scan, String>),
    Img(String, Option<PathBuf>),
    Open(Kind),
    /// pick what CS:GO shows for a skin it doesn't have
    Swap(Kind),
    /// back to the automatic one
    SwapReset(Kind),
    Model(u16),
    Query(String),
    Sel(u16, u32),
    Seed(String),
    Wear(f32),
    Apply,
    Keep,
    Close,
    Reset(Kind),
    /// switch to another demo of the render: "demo|player"
    Target(String),
    /// the current knife choice goes to every demo of the render
    KnifeAll,
    SkinsAll,
}

pub struct Picker {
    kind: Kind,
    /// the skin that needs a replacement in CS:GO: only skins of CS:GO are listed
    swap: Option<Chosen>,
    /// model (knives can change it)
    def: u16,
    defs: Vec<u16>,
    query: String,
    sel: Option<(u16, u32)>,
    seed: String,
    wear: f32,
}

#[derive(Default)]
pub struct SkUi {
    cat: Option<Arc<Catalog>>,
    cat_busy: bool,
    cat_err: Option<String>,
    /// parsed items by "demo|player|clips"
    scans: HashMap<String, Scan>,
    scanning: Option<String>,
    err: Option<String>,
    /// the clips that couldn't be parsed: they are tried again only by the button
    failed: Option<String>,
    /// skin choice for "demo|player"
    key: String,
    pub choice: Choice,
    pub picker: Option<Picker>,
    /// images: None while downloading or if it failed
    imgs: HashMap<String, Option<image::Handle>>,
    /// which demo of the render is being edited ("demo|player"); None: the first one
    target: Option<String>,
    /// skins replaced across all demos of the render (for the step summary)
    pub total: usize,
}

/// A demo of the render whose skins can be changed
struct SkTarget {
    path: String,
    player: String,
    /// of the player, where the demos don't all show the same one
    name: String,
    ranges: Vec<(u32, u32)>,
    map: String,
    open: bool,
}

impl SkTarget {
    fn key(&self) -> String {
        format!("{}|{}", self.path, self.player)
    }
}

fn strip_class(c: &str) -> String {
    c.trim_start_matches("CWeapon").trim_start_matches('C').to_string()
}

impl App {
    /// Every player of every demo of the render: the open one (if moments are picked in it), then the reel's.
    /// Skins are kept per demo and player
    fn sk_targets(&self) -> Vec<SkTarget> {
        if self.tab == crate::tab::CSGO {
            let mut v: Vec<SkTarget> = Vec::new();
            for p in &self.cg.pick {
                let r = (p.clip.start.max(0) as u32, p.clip.end.max(0) as u32);
                match v.iter_mut().find(|t| t.path == p.demo && t.player == p.clip.steamid) {
                    Some(t) => t.ranges.push(r),
                    None => v.push(SkTarget { path: p.demo.clone(), player: p.clip.steamid.clone(), name: p.player.clone(), ranges: vec![r], map: p.map.clone(), open: self.cg_open(p) }),
                }
            }
            return v;
        }
        let mut v: Vec<SkTarget> = Vec::new();
        if let Some((p, players)) = self.demo.targets() {
            for (x, rounds) in players {
                let ranges = p.clips.iter().filter(|c| c.steamid == x.id && rounds.contains(&c.round)).map(|c| (c.start.max(0) as u32, c.end.max(0) as u32)).collect();
                v.push(SkTarget { path: p.path.clone(), player: x.id.clone(), name: x.name.clone(), ranges, map: self.demo_map(), open: true });
            }
        }
        for e in self.demo.others() {
            let r = (e.clip.start.max(0) as u32, e.clip.end.max(0) as u32);
            match v.iter_mut().find(|t| t.path == e.demo && t.player == e.clip.steamid) {
                Some(t) => t.ranges.push(r),
                None => v.push(SkTarget { path: e.demo.clone(), player: e.clip.steamid.clone(), name: e.player.clone(), ranges: vec![r], map: e.map.clone(), open: false }),
            }
        }
        v
    }

    fn sk_target(&self) -> Option<SkTarget> {
        let mut ts = self.sk_targets();
        let i = self.sk.target.as_ref().and_then(|k| ts.iter().position(|t| &t.key() == k)).unwrap_or(0);
        (i < ts.len()).then(|| ts.swap_remove(i))
    }

    /// Keys for the current demo: (demo|player, demo|player|clips) and the clips to parse
    fn sk_keys(&self) -> Option<(String, String, String, String, Vec<(u32, u32)>)> {
        let SkTarget { path, player, ranges, .. } = self.sk_target()?;
        let k = format!("{path}|{player}");
        let rk = format!("{k}|{}", ranges.iter().map(|r| format!("{}-{}", r.0, r.1)).collect::<Vec<_>>().join(","));
        Some((path, player, k, rk, ranges))
    }

    fn sk_scan(&self) -> Option<&Scan> {
        let (.., rk, _) = self.sk_keys()?;
        self.sk.scans.get(&rk)
    }

    /// On the Skins step: load the choice for this demo and player, the catalog, and parse items
    pub(crate) fn sk_sync(&mut self) -> Task<Msg> {
        if self.tab != crate::tab::CSGO && self.wz_step() != 5 {
            return Task::none();
        }
        let Some((path, player, k, rk, ranges)) = self.sk_keys() else {
            self.sk.total = 0;
            return Task::none();
        };
        let mut tasks = Vec::new();
        if self.sk.key != k {
            self.sk.choice = skincat::choice(&path, &player);
            self.sk.key = k;
            self.sk.picker = None;
        }
        self.sk_recount();
        if self.sk.cat.is_none() && !self.sk.cat_busy && self.sk.cat_err.is_none() {
            self.sk.cat_busy = true;
            self.sk.cat_err = None;
            tasks.push(Task::perform(blocking(|| skincat::load().map(Arc::new)), |r| Msg::Skin(SkMsg::Catalog(r))));
        }
        if !self.sk.scans.contains_key(&rk) && self.sk.scanning.is_none() && self.sk.failed.as_ref() != Some(&rk) {
            self.sk.scanning = Some(rk.clone());
            self.sk.err = None;
            tasks.push(Task::perform(blocking(move || clipforge_core::skins::scan_items(path, player, ranges)), move |r| Msg::Skin(SkMsg::Scanned(rk.clone(), r))));
        }
        tasks.extend(self.sk_want_imgs());
        Task::batch(tasks)
    }

    /// Download the images that are visible now (item list or the picker grid)
    fn sk_want_imgs(&mut self) -> Vec<Task<Msg>> {
        let Some(cat) = self.sk.cat.clone() else { return vec![] };
        let mut urls: Vec<String> = Vec::new();
        if let Some(p) = &self.sk.picker {
            urls.extend(self.picker_list(&cat, p).iter().map(|s| s.image.clone()));
        } else if let Some(scan) = self.sk_scan() {
            let items = scan.weapons.iter().chain(scan.knives.iter()).chain(scan.gloves.iter());
            urls.extend(items.filter_map(|i| i.finish.and_then(|f| cat.find(i.def, f.paint)).map(|s| s.image.clone())));
            let ch = &self.sk.choice;
            urls.extend(ch.weapons.values().chain(ch.knife.iter()).chain(ch.gloves.iter()).filter_map(|c| cat.find(c.def, c.paint)).map(|s| s.image.clone()));
        }
        let mut tasks = Vec::new();
        for u in urls {
            if u.is_empty() || self.sk.imgs.contains_key(&u) {
                continue;
            }
            self.sk.imgs.insert(u.clone(), None);
            let u2 = u.clone();
            tasks.push(Task::perform(blocking(move || skincat::image(&u2)), move |p| Msg::Skin(SkMsg::Img(u.clone(), p))));
        }
        tasks
    }

    fn picker_list<'c>(&self, cat: &'c Catalog, p: &Picker) -> Vec<&'c Skin> {
        let q = p.query.trim().to_lowercase();
        cat.by_weapon.get(&p.def).map(|v| v.iter().filter(|s| p.swap.is_none() || looks::exists(s.def, s.paint)).filter(|s| q.is_empty() || s.name.to_lowercase().contains(&q)).collect()).unwrap_or_default()
    }

    fn sk_save(&mut self) {
        if let Some((path, player, ..)) = self.sk_keys() {
            let _ = skincat::save_choice(&path, &player, &self.sk.choice);
        }
        self.sk_recount();
    }

    /// Replaced skins over all demos of the render (saved choices; the current one from memory)
    fn sk_recount(&mut self) {
        let cur = self.sk_keys().map(|k| k.2);
        self.sk.total = self.sk_targets().iter().map(|t| if Some(t.key()) == cur { self.sk.choice.count() } else { skincat::choice(&t.path, &t.player).count() }).sum();
    }

    /// Item skin in the demo (like origOf)
    fn orig(&self, item: Option<&Item>) -> Option<Chosen> {
        let i = item?;
        let f = i.finish?;
        Some(Chosen { def: i.def, paint: f.paint, seed: f.seed, wear: f.wear })
    }

    fn current(&self, kind: Kind) -> Option<Chosen> {
        let ch = &self.sk.choice;
        match kind {
            Kind::Weapon(d) => ch.weapons.get(&d.to_string()).copied(),
            Kind::Knife => ch.knife,
            Kind::Gloves => ch.gloves,
        }
    }

    fn knife_item(&self) -> Option<&Item> {
        let s = self.sk_scan()?;
        s.knives.iter().find(|k| k.finish.is_some()).or(s.knives.first())
    }

    fn orig_of(&self, kind: Kind) -> Option<Chosen> {
        let s = self.sk_scan()?;
        match kind {
            Kind::Weapon(d) => self.orig(s.weapons.iter().find(|w| w.def == d)),
            Kind::Knife => self.orig(self.knife_item()),
            Kind::Gloves => self.orig(s.gloves.as_ref()),
        }
    }

    pub(crate) fn skin_update(&mut self, m: SkMsg) -> Task<Msg> {
        self.now = std::time::Instant::now();
        match m {
            SkMsg::Catalog(r) => {
                self.sk.cat_busy = false;
                match r {
                    Ok(c) => self.sk.cat = Some(c),
                    Err(e) => self.sk.cat_err = Some(e),
                }
                if std::env::var_os("CLIPFORGE_SKPICK").is_some() && self.sk.picker.is_none() {
                    if let Some(d) = self.sk_scan().and_then(|s| s.weapons.iter().find(|w| w.finish.is_some())).map(|w| w.def) {
                        return Task::batch([Task::batch(self.sk_want_imgs()), Task::done(Msg::Skin(SkMsg::Open(Kind::Weapon(d))))]);
                    }
                }
                return Task::batch(self.sk_want_imgs());
            }
            SkMsg::Scan => {
                self.sk.err = None;
                self.sk.cat_err = None;
                self.sk.failed = None;
                if let Some((.., rk, _)) = self.sk_keys() {
                    self.sk.scans.remove(&rk);
                }
                return self.sk_sync();
            }
            SkMsg::Scanned(rk, r) => {
                if self.sk.scanning.as_deref() == Some(rk.as_str()) {
                    self.sk.scanning = None;
                }
                match r {
                    Ok(s) => {
                        self.sk.scans.insert(rk, s);
                    }
                    Err(e) => {
                        self.sk.err = Some(e);
                        self.sk.failed = Some(rk);
                    }
                }
                // the picked clips may have changed while we were parsing
                let t = self.sk_sync();
                // CLIPFORGE_SKPICK opens the picker for the first weapon right away (for testing)
                if std::env::var_os("CLIPFORGE_SKPICK").is_some() && self.sk.picker.is_none() {
                    if let Some(d) = self.sk_scan().and_then(|s| s.weapons.iter().find(|w| w.finish.is_some())).map(|w| w.def) {
                        return Task::batch([t, Task::done(Msg::Skin(SkMsg::Open(Kind::Weapon(d))))]);
                    }
                }
                return Task::batch([t, Task::batch(self.sk_want_imgs())]);
            }
            SkMsg::Img(url, p) => {
                self.sk.imgs.insert(url, p.map(image::Handle::from_path));
            }
            SkMsg::Open(_) | SkMsg::Swap(_) => {
                let (SkMsg::Open(kind) | SkMsg::Swap(kind)) = m else { return Task::none() };
                let Some(cat) = self.sk.cat.clone() else { return Task::none() };
                let mut cur = self.current(kind);
                let mut orig = self.orig_of(kind);
                let swap = cur.or(orig).filter(|_| matches!(m, SkMsg::Swap(_)));
                if let Some(c) = &swap {
                    cur = Some(looks::shown(c, &self.sk.choice));
                    orig = None;
                }
                let base = match kind {
                    Kind::Weapon(d) => d,
                    Kind::Knife => self.knife_item().map_or(cat.knives.first().copied().unwrap_or(500), |k| k.def),
                    // default gloves (index 0) aren't a model to pick: start from the first real one
                    Kind::Gloves => self.sk_scan().and_then(|s| s.gloves.as_ref()).map(|g| g.def).filter(|d| *d != 0).or(cat.gloves.first().copied()).unwrap_or(0),
                };
                let base = swap.map_or(base, |_| cur.map_or(base, |c| c.def));
                let defs: Vec<u16> = match kind {
                    Kind::Knife => std::iter::once(base).chain(cat.knives.iter().copied().filter(|d| *d != base)).collect(),
                    Kind::Gloves => std::iter::once(base).chain(cat.gloves.iter().copied().filter(|d| *d != base)).collect(),
                    _ => vec![base],
                };
                let defs = defs.into_iter().filter(|d| swap.is_none() || looks::exists(*d, 0)).collect();
                let seed = cur.or(orig).map_or(1, |c| c.seed);
                let wear = cur.or(orig).map_or(0.05, |c| c.wear);
                self.sk.picker = Some(Picker {
                    kind,
                    swap,
                    def: cur.or(orig).map_or(base, |c| c.def),
                    defs,
                    query: String::new(),
                    sel: cur.map(|c| (c.def, c.paint)),
                    seed: seed.to_string(),
                    wear,
                });
                return Task::batch(self.sk_want_imgs());
            }
            SkMsg::Model(d) => {
                if let Some(p) = &mut self.sk.picker {
                    p.def = d;
                    p.sel = None;
                }
                return Task::batch(self.sk_want_imgs());
            }
            SkMsg::Query(q) => {
                if let Some(p) = &mut self.sk.picker {
                    p.query = q;
                }
                return Task::batch(self.sk_want_imgs());
            }
            SkMsg::Sel(def, paint) => {
                let range = self.sk.cat.as_ref().and_then(|c| c.find(def, paint)).map(|s| (s.min, s.max));
                if let Some(p) = &mut self.sk.picker {
                    p.sel = Some((def, paint));
                    if let Some((lo, hi)) = range {
                        p.wear = p.wear.clamp(lo, hi);
                    }
                }
            }
            SkMsg::Seed(s) => {
                if let Some(p) = &mut self.sk.picker {
                    if s.is_empty() || s.parse::<u32>().is_ok_and(|v| v <= 1000) {
                        p.seed = s;
                    }
                }
            }
            SkMsg::Wear(w) => {
                if let Some(p) = &mut self.sk.picker {
                    p.wear = w;
                }
            }
            SkMsg::Apply | SkMsg::Keep => {
                let Some(p) = self.sk.picker.take() else { return Task::none() };
                let chosen = match (&m, p.sel) {
                    (SkMsg::Apply, Some((def, paint))) => Some(Chosen { def, paint, seed: p.seed.parse().unwrap_or(0), wear: p.wear }),
                    _ => None,
                };
                match (p.swap, chosen) {
                    (Some(s), Some(c)) => {
                        self.sk.choice.csgo.insert(looks::key(&s), c);
                        self.sk_save();
                    }
                    (Some(s), None) => {
                        self.sk.choice.csgo.remove(&looks::key(&s));
                        self.sk_save();
                    }
                    (None, c) => self.set_choice(p.kind, c),
                }
                return Task::batch(self.sk_want_imgs());
            }
            SkMsg::Close => self.sk.picker = None,
            SkMsg::Target(k) => {
                self.sk.target = Some(k);
                self.sk.picker = None;
                self.sk.err = None;
                return self.sk_sync();
            }
            SkMsg::KnifeAll => {
                let (knife, gloves) = (self.sk.choice.knife, self.sk.choice.gloves);
                if knife.is_none() && gloves.is_none() { return Task::none() }
                let cur = self.sk_keys().map(|k| k.2);
                for t in self.sk_targets().into_iter().filter(|t| Some(t.key()) != cur) {
                    let mut c = skincat::choice(&t.path, &t.player);
                    if knife.is_some() { c.knife = knife; }
                    if gloves.is_some() { c.gloves = gloves; }
                    let _ = skincat::save_choice(&t.path, &t.player, &c);
                }
                self.sk_recount();
            }
            SkMsg::SkinsAll => {
                let src = self.sk.choice.clone();
                if src.is_empty() { return Task::none() }
                let cur = self.sk_keys().map(|k| k.2);
                for t in self.sk_targets().into_iter().filter(|t| Some(t.key()) != cur) {
                    let _ = skincat::save_choice(&t.path, &t.player, &src);
                }
                self.sk_recount();
            }
            SkMsg::Reset(kind) => {
                self.set_choice(kind, None);
                return Task::batch(self.sk_want_imgs());
            }
            SkMsg::SwapReset(kind) => {
                if let Some(c) = self.current(kind).or(self.orig_of(kind)) {
                    self.sk.choice.csgo.remove(&looks::key(&c));
                    self.sk_save();
                }
            }
        }
        Task::none()
    }

    fn set_choice(&mut self, kind: Kind, c: Option<Chosen>) {
        let ch = &mut self.sk.choice;
        match kind {
            Kind::Weapon(d) => {
                match c {
                    Some(c) => ch.weapons.insert(d.to_string(), c),
                    None => ch.weapons.remove(&d.to_string()),
                };
            }
            Kind::Knife => ch.knife = c,
            Kind::Gloves => ch.gloves = c,
        }
        self.sk_save();
    }

    // ---------- view ----------

    fn skin_icon<'a>(&self, skin: Option<&Skin>, w: f32, h: f32) -> Element<'a, Msg> {
        let rar = skin.map_or(col(LINE_HI), |s| col(s.color));
        let inner: Element<Msg> = match skin.and_then(|s| self.sk.imgs.get(&s.image)).and_then(|h| h.clone()) {
            Some(handle) => image(handle).width(Length::Fill).height(Length::Fill).content_fit(iced::ContentFit::Contain).into(),
            None if skin.is_some() => text("···").font(MONO).size(11).color(col(DIM)).into(),
            None => container(Space::new()).width(w * 0.46).height(2).style(|_| crate::bg(col(LINE_HI))).into(),
        };
        container(inner)
            .width(w)
            .height(h)
            .padding(Padding { top: 4.0, left: 4.0, right: 4.0, bottom: 7.0 })
            .center_x(w)
            .center_y(h)
            .style(move |_| container::Style {
                background: Some(Background::Gradient(iced::Gradient::Linear(
                    iced::gradient::Linear::new(std::f32::consts::PI).add_stop(0.0, Color::from_rgb8(0x1d, 0x27, 0x33)).add_stop(0.94, Color::from_rgb8(0x0b, 0x10, 0x16)).add_stop(0.945, rar).add_stop(1.0, rar),
                ))),
                border: Border { color: col(LINE_HI), width: 1.0, radius: 8.0.into() },
                ..Default::default()
            })
            .into()
    }

    /// Demo chip: the current one is highlighted
    fn target_chip<'a>(&self, id: H, label: String, active: bool, msg: Msg) -> Element<'a, Msg> {
        let h = self.hv(id);
        let b = container(text(label).font(UI_M).size(12.5).color(if active { Color::WHITE } else { mix(col(DIM), col(TEXT), h) }).wrapping(text::Wrapping::None)).padding([6, 12]).style(move |_| container::Style {
            background: Some(Background::Color(if active { ca(ACC, 0.18) } else { white(0.03 + 0.04 * h) })),
            border: Border { color: if active { ca(ACC, 0.7) } else { mix(col(LINE_HI), ca(ACC, 0.6), h) }, width: 1.0, radius: 9.0.into() },
            ..Default::default()
        });
        mouse_area(b).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).on_press(msg).interaction(mouse::Interaction::Pointer).into()
    }

    fn sk_chip<'a>(&self, id: H, label: &'a str, on: bool, msg: Msg) -> Element<'a, Msg> {
        let h = if on { self.hv(id) } else { 0.0 };
        let sl = self.sel(id, on);
        let b = container(text(label).font(UI_M).size(13).color(mix(fade(col(DIM), 0.6), mix(col(TEXT), Color::WHITE, h), sl))).padding([6, 12]).style(move |_| container::Style {
            background: Some(Background::Color(white(0.03 + 0.04 * h))),
            border: Border { color: mix(col(LINE_HI), ca(ACC, 0.6), h), width: 1.0, radius: 9.0.into() },
            ..Default::default()
        });
        let m = mouse_area(b).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false));
        if on { m.on_press(msg).interaction(mouse::Interaction::Pointer).into() } else { m.into() }
    }

    /// Item row: icon, weapon, skin (from the demo or chosen), buttons
    #[allow(clippy::too_many_arguments)]
    fn item_row<'a>(&self, n: u32, cat: &Catalog, label: String, kind: Kind, disabled: Option<&'a str>, note: Option<String>) -> Element<'a, Msg> {
        let orig = self.orig_of(kind);
        let chosen = self.current(kind);
        let shown = chosen.or(orig);
        let skin = shown.and_then(|c| cat.find(c.def, c.paint));
        let skin_name = match (shown, skin) {
            (_, Some(s)) => s.short.clone(),
            (Some(c), None) => format!("paint {}", c.paint),
            _ => t!("default finish").into(),
        };
        let rar = skin.map_or(col(TEXT), |s| col(s.color));
        let mut skin_line = row![text(skin_name).size(13.5).color(rar).wrapping(text::Wrapping::None)].spacing(6);
        if let Some(c) = chosen {
            skin_line = skin_line.push(text(format!("· {} · seed {}", skincat::wear_name(c.wear), c.seed)).font(MONO).size(11).color(col(DIM)).wrapping(text::Wrapping::None));
        }
        let mut info = column![text(label).font(UI_M).size(14).color(Color::WHITE).wrapping(text::Wrapping::None), skin_line].spacing(3);
        if let Some(t) = disabled.map(str::to_string).or(note) {
            info = info.push(text(t).size(11.5).color(col(DIM)));
        }
        let mut btns = row![].spacing(6).align_y(iced::Alignment::Center);
        if let Some(c) = shown.filter(|c| self.tab == crate::tab::CSGO && !looks::exists(c.def, c.paint)) {
            let own = self.sk.choice.csgo.contains_key(&looks::key(&c));
            let r = looks::shown(&c, &self.sk.choice);
            let name = match cat.find(r.def, r.paint) {
                Some(s) if r.def != c.def => s.name.clone(),
                Some(s) => s.short.clone(),
                None => t!("default finish").into(),
            };
            info = info.push(text(t!("CS:GO doesn't have this skin, there it will be: {name}", name)).size(11.5).color(col(WARN)));
            if c.def != 31 {
                if own {
                    btns = btns.push(self.sk_chip(H::Sk(HV_ROW + n * 4 + 3), t!("Closest one"), true, Msg::Skin(SkMsg::SwapReset(kind))));
                }
                btns = btns.push(self.sk_chip(H::Sk(HV_ROW + n * 4 + 2), t!("Another one for CS:GO"), true, Msg::Skin(SkMsg::Swap(kind))));
            }
        }
        if chosen.is_some() {
            btns = btns.push(self.sk_chip(H::Sk(HV_ROW + n * 4), "↺", true, Msg::Skin(SkMsg::Reset(kind))));
        }
        btns = btns.push(self.sk_chip(H::Sk(HV_ROW + n * 4 + 1), if chosen.is_some() { t!("Change") } else { t!("Change skin") }, disabled.is_none(), Msg::Skin(SkMsg::Open(kind))));
        let changed = chosen.is_some();
        let a = if disabled.is_some() { 0.55 } else { 1.0 };
        container(
            row![self.skin_icon(skin, 84.0, 56.0), container(info).width(Length::Fill).clip(true), btns].spacing(14).align_y(iced::Alignment::Center),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(if changed { ca(ACC, 0.05) } else { white(0.015 * a) })),
            border: Border { color: if changed { ca(ACC, 0.5) } else { fade(col(LINE), a) }, width: 1.0, radius: 12.0.into() },
            ..Default::default()
        })
        .into()
    }

    pub(crate) fn skins_step(&self) -> Element<'_, Msg> {
        let sum = if self.sk.total == 0 { t!("as in demo").to_string() } else { t!("replaced: {n}", n = self.sk.total) };
        let intro = text(t!("Which weapons the player holds in the picked clips: only what ends up on screen is worth changing. The knife and gloves are always available. Skins change only in the recording, the demo stays as it was.")).size(12.5).color(col(DIM));
        let targets = self.sk_targets();
        let body = self.sk_items(self.sk_demos(column![intro].spacing(12), &targets), targets.is_empty());
        column![self.actors_card(), self.card(t!("Skins"), sum, body, Length::Fill)].spacing(16).into()
    }

    /// Other models for the players
    fn actors_card(&self) -> Element<'_, Msg> {
        let fx = &self.clip.fx;
        let on = fx.dressed();
        let (now, _, hint) = WHO.iter().find(|w| w.0 == fx.actors_who).unwrap_or(&WHO[0]);
        let who = row(WHO.iter().enumerate().map(|(i, w)| self.pill(H::Sk(HV_ACTOR + i as u32), tr(w.1), w.0 == *now, Msg::Clip(CMsg::Actors(w.0))))).spacing(6);
        let looks = LOOKS.iter().zip(LOOK_PICS.iter()).enumerate().map(|(i, (l, pic))| {
            self.pic_card(H::Sk(HV_LOOK + i as u32), pic.clone(), 1.45, tr(l.1), tr(l.2), on && fx.actors_look == l.0, 0.0, Msg::Clip(CMsg::ActorsLook(l.0)))
        });
        let body = column![
            text(t!("Changes how the players look in the video. They move as they did and are as tall, the head is where it was, so shots land right. Only in the recording, the demo stays as it was.")).size(12.5).color(col(DIM)),
            row![who, text(tr(hint)).size(12.5).color(if on { col(TEXT) } else { col(DIM) })].spacing(14).align_y(iced::Alignment::Center),
            crate::equal::equal(looks.collect(), 10.0),
        ]
        .spacing(12);
        self.card(t!("Player models"), if on { look_sum(&fx.actors_look) } else { t!("as in demo") }.into(), body, Length::Fill)
    }

    /// With several players or demos: whose skins the list shows, and buttons that give them all the same
    fn sk_demos<'a>(&'a self, mut body: iced::widget::Column<'a, Msg>, targets: &[SkTarget]) -> iced::widget::Column<'a, Msg> {
        if targets.len() > 1 {
            let cur = self.sk_target().map(|t| t.key());
            let mut chips = row![].spacing(8);
            for (i, t) in targets.iter().enumerate() {
                let k = t.key();
                let n = if Some(&k) == cur.as_ref() { self.sk.choice.count() } else { skincat::choice(&t.path, &t.player).count() };
                let mut label = if t.map.is_empty() { "demo".to_string() } else { crate::home::map_name(&t.map) };
                if !t.name.is_empty() { label += &format!(" · {}", t.name); }
                label += &format!(" · {}", clipforge_core::i18n::plural(t.ranges.len() as u64, "{n} moment", "{n} moments"));
                if t.open { label += &format!(" · {}", t!("open demo")); }
                if n > 0 { label += " ★"; }
                chips = chips.push(self.target_chip(H::Sk(HV_TGT + i as u32), label, Some(&k) == cur.as_ref(), Msg::Skin(SkMsg::Target(k))));
            }
            body = body.push(column![
                text(t!("Every player has their own skins in every demo. Whose to change:")).size(12.5).color(col(DIM)),
                iced::widget::scrollable(chips).direction(iced::widget::scrollable::Direction::Horizontal(iced::widget::scrollable::Scrollbar::new().width(4).scroller_width(4))),
            ].spacing(8));
            let mut all = row![].spacing(8);
            if self.sk.choice.knife.is_some() || self.sk.choice.gloves.is_some() {
                all = all.push(self.sk_chip(H::Sk(HV_ALL), t!("Knife and gloves for everyone in the render"), true, Msg::Skin(SkMsg::KnifeAll)));
            }
            if !self.sk.choice.is_empty() {
                all = all.push(self.sk_chip(H::Sk(HV_ALL_SKINS), t!("All skins for everyone in the render"), true, Msg::Skin(SkMsg::SkinsAll)));
            }
            body = body.push(all);
        }
        body
    }

    /// The same list on the CS:GO tab
    pub(crate) fn skins_csgo(&self) -> Element<'_, Msg> {
        let sum = if self.sk.total == 0 { t!("as in demo").to_string() } else { t!("replaced: {n}", n = self.sk.total) };
        let intro = text(t!("The skins are the same in both games, the knife and gloves too. If CS:GO doesn't have one, the closest skin takes its place.")).size(12.5).color(col(DIM));
        let body = self.sk_items(self.sk_demos(column![intro].spacing(12), &self.sk_targets()), false);
        self.card(t!("Skins"), sum, body, Length::Fill)
    }

    /// Weapons, knife and gloves of the picked moments, one row each
    fn sk_items<'a>(&'a self, mut body: iced::widget::Column<'a, Msg>, nothing: bool) -> iced::widget::Column<'a, Msg> {
        let busy = self.sk.scanning.is_some();
        match (self.sk_scan(), &self.sk.cat) {
            _ if busy => body = body.push(status(t!("Parsing the demo: looking for weapons in the clips..."))),
            (None, _) if nothing => body = body.push(text(t!("No moments are picked: nothing to look for weapons in.")).size(12.5).color(col(WARN))),
            (None, _) => {
                if let Some(e) = &self.sk.err {
                    body = body.push(text(e.clone()).font(MONO).size(12).color(col(0xff6b81)));
                }
                body = body.push(row![self.sk_chip(H::Sk(HV_SCAN), t!("Find weapons in clips"), true, Msg::Skin(SkMsg::Scan))]);
            }
            (Some(_), None) => {
                body = body.push(match &self.sk.cat_err {
                    Some(e) => column![
                        text(e.clone()).font(MONO).size(12).color(col(0xff6b81)),
                        row![self.sk_chip(H::Sk(HV_SCAN), t!("Retry"), true, Msg::Skin(SkMsg::Scan))],
                    ]
                    .spacing(8)
                    .into(),
                    None => status(t!("Loading skin catalog...")),
                })
            }
            (Some(scan), Some(cat)) => {
                let mut n = 0;
                for w in &scan.weapons {
                    let label = cat.name(w.def).map_or_else(|| strip_class(&w.class), str::to_string);
                    body = body.push(self.item_row(n, cat, label, Kind::Weapon(w.def), None, None));
                    n += 1;
                }
                if scan.weapons.is_empty() {
                    body = body.push(status(t!("The player didn't hold a gun in these clips.")));
                }
                match self.knife_item() {
                    Some(k) => {
                        let model = self.sk.choice.knife.map_or(k.def, |c| c.def);
                        let label = t!("Knife · {m}", m = cat.name(model).unwrap_or(t!("default")));
                        let note = if scan.knives.len() > 1 {
                            t!("Replaces all of the player's knives, on both T and CT")
                        } else {
                            t!("Any knife model and finish")
                        };
                        body = body.push(self.item_row(n, cat, label, Kind::Knife, None, Some(note.into())));
                    }
                    None => body = body.push(status(t!("The player has no knife in this demo."))),
                }
                n += 1;
                let g = scan.gloves.as_ref();
                let label = match g.and_then(|g| cat.name(g.def)) {
                    Some(nm) => t!("Gloves · {nm}", nm),
                    None => t!("Gloves").into(),
                };
                let off = g.is_none().then_some(t!("The player isn't seen in these clips"));
                body = body.push(self.item_row(n, cat, label, Kind::Gloves, off, None));
            }
        }
        body
    }

    /// Skin picker over the whole window
    pub(crate) fn skin_picker(&self) -> Option<Element<'_, Msg>> {
        let p = self.sk.picker.as_ref()?;
        let cat = self.sk.cat.as_ref()?;
        let orig = self.orig_of(p.kind);
        let title = match p.kind {
            _ if p.swap.is_some() => t!("In CS:GO instead of {name}", name = p.swap.and_then(|s| cat.find(s.def, s.paint)).map_or("", |s| s.short.as_str())),
            Kind::Knife => t!("Knife").to_string(),
            Kind::Gloves => cat.name(p.def).unwrap_or(t!("Gloves")).to_string(),
            Kind::Weapon(d) => cat.name(d).unwrap_or(t!("Weapon")).to_string(),
        };
        let x = {
            let id = H::Sk(HV_X);
            let h = self.hv(id);
            mouse_area(container(text("×").size(20).color(mix(col(DIM), Color::WHITE, h))).center_x(32).center_y(32))
                .on_press(Msg::Skin(SkMsg::Close))
                .on_enter(Msg::Hover(id, true))
                .on_exit(Msg::Hover(id, false))
                .interaction(mouse::Interaction::Pointer)
        };
        let head = row![
            text(title).font(UI_M).size(17).color(Color::WHITE),
            text_input(t!("search skins..."), &p.query).on_input(|q| Msg::Skin(SkMsg::Query(q))).font(MONO).size(13).padding([8, 10]).width(Length::Fill).style(crate::studio::field_style),
            x,
        ]
        .spacing(16)
        .align_y(iced::Alignment::Center);
        let mut col_ = column![head].spacing(12);
        if p.defs.len() > 1 {
            let models = row(p.defs.iter().enumerate().map(|(i, d)| {
                let label = match (cat.name(*d), orig.is_some_and(|o| o.def == *d)) {
                    (Some(n), true) => t!("{n} · now", n),
                    (Some(n), false) => n.to_string(),
                    (None, _) => d.to_string(),
                };
                self.pill(H::Sk(HV_MODEL + i as u32), crate::studio::leak(label), p.def == *d, Msg::Skin(SkMsg::Model(*d)))
            }))
            .spacing(6)
            .wrap()
            .vertical_spacing(6);
            col_ = col_.push(models);
        }
        let list = self.picker_list(cat, p);
        let cards: Vec<Element<Msg>> = list
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let on = p.sel == Some((s.def, s.paint));
                let now = orig.is_some_and(|o| o.def == s.def && o.paint == s.paint);
                let id = H::Sk(HV_CARD + i as u32);
                let h = if on { 0.0 } else { self.hv(id) };
                let sl = self.sel(id, on);
                let mut name = row![text(s.short.clone()).size(12.5).color(mix(col(TEXT), Color::WHITE, sl)).wrapping(text::Wrapping::None)].spacing(6);
                if now {
                    name = name.push(text(t!("now")).font(MONO).size(10).color(col(ACC)));
                }
                let b = container(column![self.skin_icon(Some(s), 136.0, 90.0), container(name).clip(true)].spacing(6))
                    .padding(6)
                    .width(150)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(mix(white(0.02 + 0.03 * h), ca(ACC, 0.12), sl))),
                        border: Border { color: mix(mix(col(LINE), col(LINE_HI), h), ca(ACC, 0.8), sl), width: 1.0, radius: 11.0.into() },
                        ..Default::default()
                    });
                mouse_area(crate::shift::shift(b, Vector::new(0.0, -2.0 * h)))
                    .on_press(Msg::Skin(SkMsg::Sel(s.def, s.paint)))
                    .on_enter(Msg::Hover(id, true))
                    .on_exit(Msg::Hover(id, false))
                    .interaction(mouse::Interaction::Pointer)
                    .into()
            })
            .collect();
        let grid: Element<Msg> = if cards.is_empty() {
            container(text(t!("Nothing found")).size(13).color(col(DIM))).padding(20).into()
        } else {
            row(cards).spacing(10).wrap().vertical_spacing(10).into()
        };
        col_ = col_.push(scrollable(container(grid).padding(Padding { right: 12.0, ..Padding::ZERO })).height(Length::Fill).style(crate::scroll_style));

        let range = p.sel.and_then(|(d, pt)| cat.find(d, pt)).map_or((0.0, 1.0), |s| (s.min, s.max.max(s.min + 0.001)));
        let wear = slider(range.0..=range.1, p.wear.clamp(range.0, range.1), |w| Msg::Skin(SkMsg::Wear(w))).step(0.001_f32).height(20).style(crate::studio::slider_style);
        let foot = row![
            column![
                text(t!("pattern (seed)")).font(MONO).size(11).color(col(DIM)),
                text_input("1", &p.seed).on_input(|s| Msg::Skin(SkMsg::Seed(s))).font(MONO).size(13).padding([8, 10]).width(110).style(crate::studio::field_style),
            ]
            .spacing(5),
            column![
                row![
                    text(t!("Wear")).size(13.5).color(col(TEXT)),
                    space::horizontal(),
                    text(format!("{:.3} · {}", p.wear, skincat::wear_name(p.wear))).font(MONO_B).size(12.5).color(col(ACC)),
                ],
                wear,
            ]
            .spacing(6)
            .width(Length::Fill),
            self.ghost_btn(H::Sk(HV_KEEP), if p.swap.is_some() { t!("Closest one") } else { t!("Keep as in demo") }.into(), Msg::Skin(SkMsg::Keep)),
            self.go_btn(H::Sk(HV_APPLY), t!("Apply").into(), p.sel.is_some(), Msg::Skin(SkMsg::Apply)),
        ]
        .spacing(18)
        .align_y(iced::Alignment::End);
        col_ = col_.push(container(Space::new()).width(Length::Fill).height(1).style(|_| crate::bg(col(LINE)))).push(foot);

        let boxed = container(col_).padding(18).width(Length::Fill).max_width(1000).height(Length::Fill).max_height(760).style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb8(0x13, 0x13, 0x18))),
            border: Border { color: col(LINE_HI), width: 1.0, radius: 16.0.into() },
            shadow: crate::sh(Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.6), offset: Vector::new(0.0, 24.0), blur_radius: 60.0 }),
            ..Default::default()
        });
        // a click outside the window closes it
        let mp = self.modal_p(0);
        let back = mouse_area(container(Space::new()).width(Length::Fill).height(Length::Fill).style(move |_| crate::bg(Color::from_rgba(0.01, 0.02, 0.03, 0.72 * mp))))
            .on_press(Msg::Skin(SkMsg::Close));
        let front = container(self.pop(0, opaque(boxed), Vector::new(0.0, 18.0))).width(Length::Fill).height(Length::Fill).center_x(Length::Fill).center_y(Length::Fill).padding(24);
        Some(iced::widget::stack![back, front].into())
    }
}

#[cfg(test)]
impl App {
    /// A parsed demo with these items, for the pictures of the CS:GO tab. `pictures`: with the catalog and its images
    pub(crate) fn sk_test(&mut self, scan: Scan, pictures: bool) {
        let Some((.., k, rk, _)) = self.sk_keys() else { panic!("no moment is picked") };
        self.sk.key = k;
        self.sk.scans.insert(rk, scan);
        self.sk.cat = Some(Arc::new(if pictures { skincat::load().unwrap() } else { Catalog::default() }));
        if pictures {
            for u in self.sk_test_urls() {
                self.sk.imgs.insert(u.clone(), skincat::image(&u).map(image::Handle::from_path));
            }
        }
    }

    fn sk_test_urls(&mut self) -> Vec<String> {
        let _ = self.sk_want_imgs();
        self.sk.imgs.iter().filter(|(_, h)| h.is_none()).map(|(u, _)| u.clone()).take(60).collect()
    }

    pub(crate) fn sk_test_open(&mut self, m: SkMsg) {
        let _ = self.skin_update(m);
        for u in self.sk_test_urls() {
            self.sk.imgs.insert(u.clone(), skincat::image(&u).map(image::Handle::from_path));
        }
    }
}

fn status<'a>(t: &'a str) -> Element<'a, Msg> {
    container(text(t).size(13).color(col(DIM))).padding([10, 4]).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::renderer::{Headless, Style};
    use iced::{Event, Point, Size};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use std::time::Duration;

    /// Every model and everyone who can get it can be clicked, and the step says so in its summary.
    /// CLIPFORGE_PAGE=<png> also saves a picture of the page
    #[test]
    fn player_models_are_picked() {
        let mut app = App::new().0;
        app.clip = Default::default();
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let (w, h) = (1100u32, 560u32);
        let size = Size::new(w as f32, h as f32);
        let mut ui = UserInterface::build(app.skins_step(), size, Cache::new(), &mut r);
        let mut picks = [std::collections::BTreeSet::new(), Default::default()];
        for y in (6..h).step_by(10) {
            for x in (6..w).step_by(16) {
                let at = Point::new(x as f32, y as f32);
                let mut out = Vec::new();
                for e in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
                    ui.update(&[Event::Mouse(e)], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut out);
                }
                for m in out {
                    match m {
                        Msg::Clip(CMsg::Actors(id)) => drop(picks[0].insert(id)),
                        Msg::Clip(CMsg::ActorsLook(id)) => drop(picks[1].insert(id)),
                        _ => {}
                    }
                }
            }
        }
        drop(ui);
        assert_eq!(picks.map(|p| p.into_iter().collect::<Vec<_>>()), [vec!["all", "enemies", "mates", "none"], vec!["bike", "fat", "mix", "thin", "wheelchair"]]);
        assert!(clipforge_core::rec::actors::LOOKS.iter().chain([&clipforge_core::rec::actors::MIX]).all(|l| LOOKS.iter().any(|m| m.0 == *l)));
        assert_eq!(app.step_sum(5), t!("as in demo"));
        app.clip.fx.actors_who = "enemies".into();
        app.clip.fx.actors_look = "fat".into();
        assert_eq!(app.step_sum(5), t!("fat ones"));

        let Ok(out) = std::env::var("CLIPFORGE_PAGE") else { return };
        clipforge_core::i18n::set(clipforge_core::i18n::Lang::Ru);
        drop(app.skins_step());
        app.now += Duration::from_secs(1);
        let mut ui = UserInterface::build(app.skins_step(), size, Cache::new(), &mut r);
        ui.draw(&mut r, &iced::Theme::Dark, &Style { text_color: col(TEXT) }, mouse::Cursor::Unavailable);
        let px = r.screenshot(iced::Size::new(w, h), 1.0, col(crate::BG));
        ::image::RgbaImage::from_raw(w, h, px).unwrap().save(out).unwrap();
    }
}
