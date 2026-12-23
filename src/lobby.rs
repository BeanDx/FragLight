// MM / Premier match players on Home (experimental, opt-in).
// CS2 memory (core::lobby) is read only while players are joining: every 15 s until there are 10,
// for 3 minutes at most. After that memory is left alone; avatar, Premier, rank and FACEIT come by
// steamid from Steam, Leetify and FACEIT, once per player for the whole run.
use crate::{App, H, Msg, ca, card_style, col, fade, mix, sh, white};
use crate::{ACC, DIM, LINE, LINE_HI, MONO, MONO_B, RED, TEAL, TEXT, UI_M, WARN, blocking};
use clipforge_core::lobby::{self, LobbyPlayer, LobbyProfile, Stat};
use clipforge_core::steam_web;
use iced::widget::{Space, column, container, image, mouse_area, row, space, text, tooltip};
use iced::{Background, Border, Color, Element, Length, Padding, Shadow, Task, Vector, mouse};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const FULL: usize = 10;
pub const POLL: Duration = Duration::from_secs(15);
const GIVE_UP: Duration = Duration::from_secs(180);
const RANKED: [&str; 2] = ["competitive", "premier"];
const PREMIER_TYPE: u8 = 11;
const YEAR_MS: u64 = 365 * 86_400_000;
// no yellow or blue: those are the T and CT side colors
const PARTY_COLORS: [u32; 5] = [0x2ee6c0, 0xff5fa2, 0xa98bff, 0x7dff6a, 0xff8a3d];

#[derive(Debug, Clone)]
pub enum Prof {
    Loading,
    Ready(Box<LobbyProfile>),
}

pub struct Lobby {
    pub key: String, // the match this list belongs to: map|mode|start
    pub players: Vec<LobbyPlayer>,
    pub done: bool,
    pub busy: bool,
    pub started: Instant,
    pub err: String,
    // profiles and avatars live for the whole run
    pub profiles: HashMap<String, Prof>,
    pub attempts: HashMap<String, u32>,
    pub avatars: HashMap<String, image::Handle>,
}

/// CS2 has been updated and its new offsets aren't out yet
fn is_outdated(err: &str) -> bool {
    err == clipforge_core::i18n::tr(lobby::OUTDATED)
}

impl Lobby {
    pub fn new() -> Lobby {
        Lobby {
            key: String::new(),
            players: vec![],
            done: false,
            busy: false,
            started: Instant::now(),
            err: String::new(),
            profiles: HashMap::new(),
            attempts: HashMap::new(),
            avatars: HashMap::new(),
        }
    }
    fn prof(&self, id: &str) -> Option<&LobbyProfile> {
        match self.profiles.get(id) {
            Some(Prof::Ready(p)) => Some(p),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum LMsg {
    Poll,
    Read(String, Result<Vec<LobbyPlayer>, String>, bool),
    Reread,
    Profile(String, Result<LobbyProfile, String>),
    RetryProfile(String),
    Avatar(String, Option<image::Handle>),
    Enable,
    Open(String),
}

// ---------- numbers ----------

fn game_rating(p: &LobbyPlayer) -> Option<i64> {
    p.live.as_ref().filter(|l| l.rank_type == PREMIER_TYPE && l.rank > 0).map(|l| l.rank as i64)
}
fn premier_of(p: &LobbyPlayer, pr: Option<&LobbyProfile>) -> Option<i64> {
    game_rating(p).or_else(|| pr.and_then(|x| x.premier).map(|x| x as i64))
}

// Premier rating colors, as in game
fn tier(r: i64) -> u32 {
    match r {
        r if r >= 30000 => 0xfed700,
        r if r >= 25000 => 0xeb4b4b,
        r if r >= 20000 => 0xf03cff,
        r if r >= 15000 => 0xc166ff,
        r if r >= 10000 => 0x6a7dff,
        r if r >= 5000 => 0x8cc6ff,
        _ => 0xb0c3d9,
    }
}
fn faceit_color(l: u64) -> u32 {
    match l {
        l if l >= 10 => 0xfe1f00,
        l if l >= 8 => 0xff6309,
        l if l >= 4 => 0xffc800,
        l if l >= 2 => 0x1ce400,
        _ => 0xeeeeee,
    }
}
fn fmt_premier(r: i64) -> String {
    let s = r.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}
fn fmt_n(x: f64) -> String {
    crate::home::thousands(x.round().max(0.0) as u64)
}
fn signed(n: i32) -> String {
    if n > 0 { format!("+{n}") } else if n < 0 { format!("−{}", -n) } else { "±0".into() }
}
// the game's forecast is the new rating in some versions and the delta in others. A loss delta is <= 0
// while a new rating is always positive, so the loss value tells them apart
fn forecast(p: &LobbyPlayer) -> Option<(i32, i32, i32)> {
    let l = p.live.as_ref()?;
    if l.rank_type != PREMIER_TYPE || l.rank <= 0 || (l.win == 0 && l.loss == 0) {
        return None;
    }
    Some(if l.loss <= 0 { (l.win, l.loss, l.tie) } else { (l.win - l.rank, l.loss - l.rank, l.tie - l.rank) })
}

// Party: players who are Steam friends with each other (a link from one side is enough)
pub struct Party {
    pub id: usize,
    pub n: usize,
    pub color: u32,
}
fn parties(lb: &Lobby) -> HashMap<String, Party> {
    let ids: Vec<&str> = lb.players.iter().map(|p| p.steamid.as_str()).collect();
    let mut up: Vec<usize> = (0..ids.len()).collect();
    fn root(up: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while up[r] != r {
            r = up[r];
        }
        up[x] = r;
        r
    }
    for (a, id) in ids.iter().enumerate() {
        for f in lb.prof(id).map(|p| p.friends.as_slice()).unwrap_or(&[]) {
            if let Some(b) = ids.iter().position(|x| x == f) {
                let (ra, rb) = (root(&mut up, a), root(&mut up, b));
                up[ra] = rb;
            }
        }
    }
    let mut groups: Vec<(usize, Vec<usize>)> = vec![];
    for i in 0..ids.len() {
        let r = root(&mut up, i);
        match groups.iter_mut().find(|g| g.0 == r) {
            Some(g) => g.1.push(i),
            None => groups.push((r, vec![i])),
        }
    }
    let mut out = HashMap::new();
    for (gi, (_, g)) in groups.into_iter().filter(|g| g.1.len() > 1).enumerate() {
        for &i in &g {
            out.insert(ids[i].to_string(), Party { id: gi, n: g.len(), color: PARTY_COLORS[gi % PARTY_COLORS.len()] });
        }
    }
    out
}

// Why a player looks like a smurf or suspicious
fn suspicion(pr: Option<&LobbyProfile>, p: &LobbyPlayer) -> Vec<String> {
    let Some(pr) = pr else { return vec![] };
    let mut why = vec![];
    if let Some(l) = p.live.as_ref().filter(|l| l.rank_type == PREMIER_TYPE && l.wins > 0 && l.wins < 40 && l.rank >= 18000) {
        why.push(t!("only {w} Premier wins at a {r} rating", w = l.wins, r = fmt_premier(l.rank as i64)));
    }
    if pr.vac || pr.bans > 0 {
        why.push(t!("past bans").into());
    }
    if let Some(since) = parse_since(&pr.since) {
        if clipforge_core::util::now_ms().saturating_sub(since) < YEAR_MS {
            why.push(t!("account is under a year old").into());
        }
    }
    let strong = premier_of(p, Some(pr)).unwrap_or(0) >= 18000 || pr.faceit.unwrap_or(0) >= 9 || pr.aim.unwrap_or(0.0) >= 85.0;
    if pr.matches.is_some_and(|m| m < 150) && strong {
        why.push(t!("few matches for a high level").into());
    }
    if pr.steam_ok && !pr.public {
        why.push(t!("private profile").into());
    }
    if pr.stat.is_none() && pr.faceit.is_none() && pr.premier.is_none() && pr.matches.is_none_or(|m| m == 0) {
        why.push(t!("no match history anywhere: new or hidden account").into());
    }
    if pr.limited {
        why.push(t!("limited Steam account").into());
    }
    why
}

// "December 3, 2021" (Steam memberSince) → unix ms; the year may be missing, then it's this year
fn parse_since(s: &str) -> Option<u64> {
    const M: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let s = s.to_lowercase().replace(',', "");
    let mut it = s.split_whitespace();
    let mo = M.iter().position(|m| Some(*m) == it.next())? as i64 + 1;
    let d: i64 = it.next()?.parse().ok()?;
    let y: i64 = it.next().and_then(|y| y.parse().ok()).unwrap_or_else(|| clipforge_core::util::Local::at(clipforge_core::util::now_ms()).y);
    // day number from a date (Hinnant's algorithm, inverse)
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    (days > 0).then(|| days as u64 * 86_400_000)
}

// Lobby bests by Leetify: one player gets a badge per category
fn standouts(lb: &Lobby) -> HashMap<String, Vec<(&'static str, &'static str)>> {
    let mut out: HashMap<String, Vec<(&'static str, &'static str)>> = HashMap::new();
    let mut add = |get: &dyn Fn(&LobbyProfile) -> Option<f64>, lower: bool, label, hint| {
        let mut best: Option<(&str, f64)> = None;
        for p in &lb.players {
            if let Some(v) = lb.prof(&p.steamid).and_then(get) {
                if best.is_none_or(|(_, b)| if lower { v < b } else { v > b }) {
                    best = Some((&p.steamid, v));
                }
            }
        }
        if let Some((id, _)) = best {
            out.entry(id.to_string()).or_default().push((label, hint));
        }
    };
    add(&|p| p.aim, false, t!("aim"), t!("best aim in the lobby (Leetify)"));
    add(&|p| p.reaction_ms, true, t!("reaction"), t!("fastest reaction in the lobby (Leetify)"));
    add(&|p| p.opening, false, t!("entry"), t!("best at opening duels (Leetify)"));
    add(&|p| p.utility, false, t!("utility"), t!("best utility in the lobby (Leetify)"));
    out
}

// Team average: Premier and FACEIT elo, and how many players it's known for
#[derive(Default)]
struct Power {
    prem: Option<f64>,
    prem_n: usize,
    elo: Option<f64>,
    elo_n: usize,
}
fn power(lb: &Lobby, team: &[&LobbyPlayer]) -> Power {
    let prem: Vec<f64> = team.iter().filter_map(|p| premier_of(p, lb.prof(&p.steamid))).map(|x| x as f64).collect();
    let elo: Vec<f64> = team.iter().filter_map(|p| lb.prof(&p.steamid).and_then(|x| x.faceit_elo)).map(|x| x as f64).collect();
    let avg = |v: &[f64]| (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64);
    Power { prem: avg(&prem), prem_n: prem.len(), elo: avg(&elo), elo_n: elo.len() }
}
// Odds from the average rating: Premier if at least two per side have it, otherwise FACEIT elo
fn win_chance(a: &Power, b: &Power) -> Option<f64> {
    if a.prem_n >= 2 && b.prem_n >= 2 {
        return Some(1.0 / (1.0 + 10f64.powf((b.prem? - a.prem?) / 8000.0)));
    }
    if a.elo_n >= 2 && b.elo_n >= 2 {
        return Some(1.0 / (1.0 + 10f64.powf((b.elo? - a.elo?) / 400.0)));
    }
    None
}

// Friends stand together in the team list (where the first of them was), the rest keep their order
fn group_parties<'a>(list: &[&'a LobbyPlayer], party: &HashMap<String, Party>) -> Vec<&'a LobbyPlayer> {
    let mut out: Vec<&LobbyPlayer> = vec![];
    for &p in list {
        let pt = party.get(&p.steamid).map(|x| x.id);
        if pt.is_some() && out.iter().any(|x| party.get(&x.steamid).map(|y| y.id) == pt) {
            continue;
        }
        out.push(p);
        if pt.is_some() {
            out.extend(list.iter().filter(|x| x.steamid != p.steamid && party.get(&x.steamid).map(|y| y.id) == pt).copied());
        }
    }
    out
}

fn stat_line(st: &Stat, map: &str) -> String {
    let mut v = vec![];
    if let Some(kd) = st.kd {
        v.push(format!("K/D {kd:.2}"));
    }
    if let Some(wr) = st.wr {
        v.push(t!("{wr}% wins", wr = wr.round()));
    }
    if st.map_matches > 0 {
        v.push(format!("{map} {}%", st.map_wr.unwrap_or(0.0).round()));
    }
    v.join(" · ")
}
fn stat_hint(st: &Stat, map: &str) -> String {
    let src = match st.source.as_str() {
        "faceit" => t!("FACEIT, all time"),
        "premier" => t!("Premier (Leetify)"),
        _ => t!("Matchmaking (Leetify)"),
    };
    let mut l = vec![src.to_string()];
    if let Some(kd) = st.kd {
        l.push(if st.kd_games > 0 { t!("K/D {kd} — last {n} matches", kd = format!("{kd:.2}"), n = st.kd_games) } else { format!("K/D {kd:.2}") });
    }
    if let Some(wr) = st.wr {
        l.push(t!("{wr}% wins out of {n} matches", wr = wr.round(), n = st.matches));
    }
    if let Some(hs) = st.hs {
        l.push(t!("{hs}% headshots", hs = hs.round()));
    }
    if let Some(adr) = st.adr {
        l.push(format!("ADR {}", adr.round()));
    }
    if st.map_matches > 0 {
        let kd = st.map_kd.map(|k| format!(" · K/D {k:.2}")).unwrap_or_default();
        l.push(t!("{map}: {wr}% wins out of {n}{kd}", map, wr = st.map_wr.unwrap_or(0.0).round(), n = st.map_matches, kd));
    }
    l.join("\n")
}

// ---------- state ----------

impl App {
    /// MM and Premier only exist on Valve servers; early in a match the server isn't known yet (kind "game").
    /// Recognized community servers, local games and demos are not read.
    pub(crate) fn lobby_ranked(&self) -> bool {
        let l = &self.home.live;
        let kind = crate::home::place(l).kind;
        l.connected && (kind == "official" || kind == "game") && RANKED.contains(&l.mode.as_str())
    }

    pub(crate) fn lobby_on(&self) -> bool {
        self.settings.lobby_mem && self.lobby_ranked()
    }

    /// A different match started: collect players from scratch
    pub(crate) fn lobby_sync(&mut self) -> Task<Msg> {
        if !self.lobby_on() {
            return Task::none();
        }
        let l = &self.home.live;
        let key = format!("{}|{}|{}", l.map, l.mode, l.match_started.or(l.session_started).unwrap_or(0));
        if key == self.lobby.key {
            return Task::none();
        }
        let lb = &mut self.lobby;
        lb.key = key;
        lb.players.clear();
        lb.done = false;
        lb.busy = false;
        lb.err.clear();
        lb.started = Instant::now();
        self.lobby_update(LMsg::Poll)
    }

    fn lobby_read(&mut self, last: bool) -> Task<Msg> {
        self.lobby.busy = true;
        let key = self.lobby.key.clone();
        let cs2 = self.cs2_path().unwrap_or_default();
        Task::perform(blocking(move || lobby::players(true, &cs2)), move |r| Msg::Lobby(LMsg::Read(key.clone(), r, last)))
    }

    fn lobby_profile(&mut self, id: String) -> Task<Msg> {
        self.lobby.profiles.insert(id.clone(), Prof::Loading);
        let (map, key) = (self.home.live.map.clone(), self.settings.faceit_key.clone());
        let id2 = id.clone();
        Task::perform(blocking(move || lobby::profile(&id2, &map, &key)), move |r| Msg::Lobby(LMsg::Profile(id.clone(), r)))
    }

    pub(crate) fn lobby_update(&mut self, m: LMsg) -> Task<Msg> {
        match m {
            LMsg::Poll => {
                let lb = &mut self.lobby;
                if lb.done || lb.busy || lb.key.is_empty() {
                    return Task::none();
                }
                if lb.started.elapsed() > GIVE_UP {
                    lb.done = true;
                    return Task::none();
                }
                self.lobby_read(false)
            }
            LMsg::Reread => self.lobby_read(true),
            LMsg::Read(key, res, last) => {
                let lb = &mut self.lobby;
                if key != lb.key {
                    return Task::none();
                }
                lb.busy = false;
                match res {
                    Err(e) => {
                        // waiting for new offsets takes days, asking again during this match is pointless
                        let last = last || is_outdated(&e);
                        lb.err = e;
                        if last {
                            lb.done = true;
                        }
                        Task::none()
                    }
                    Ok(list) => {
                        lb.err.clear();
                        // players are only added: someone who left stays in the list
                        for p in list {
                            match lb.players.iter_mut().find(|x| x.steamid == p.steamid) {
                                Some(x) => {
                                    let team = if p.team.is_empty() { x.team.clone() } else { p.team.clone() };
                                    *x = LobbyPlayer { team, ..p };
                                }
                                None => lb.players.push(p),
                            }
                        }
                        lb.done |= last || lb.players.len() >= FULL;
                        let new: Vec<String> = lb.players.iter().map(|p| p.steamid.clone()).filter(|id| !lb.profiles.contains_key(id)).collect();
                        Task::batch(new.into_iter().map(|id| self.lobby_profile(id)))
                    }
                }
            }
            LMsg::Profile(id, res) => {
                let pr = res.unwrap_or_else(|_| LobbyProfile { steamid: id.clone(), ..Default::default() });
                let mut tasks = vec![];
                // Steam didn't answer (it throttles frequent requests): retry in a minute, twice at most
                let n = self.lobby.attempts.entry(id.clone()).or_insert(0);
                if !pr.steam_ok && *n < 2 {
                    *n += 1;
                    let id2 = id.clone();
                    tasks.push(Task::perform(blocking(|| std::thread::sleep(Duration::from_secs(60))), move |_| Msg::Lobby(LMsg::RetryProfile(id2.clone()))));
                }
                if !pr.avatar.is_empty() && !self.lobby.avatars.contains_key(&id) {
                    let (src, id2) = (pr.avatar.clone(), id.clone());
                    tasks.push(Task::perform(blocking(move || steam_web::image_bytes(&src).map(image::Handle::from_bytes)), move |h| {
                        Msg::Lobby(LMsg::Avatar(id2.clone(), h))
                    }));
                }
                self.lobby.profiles.insert(id, Prof::Ready(Box::new(pr)));
                Task::batch(tasks)
            }
            LMsg::RetryProfile(id) => self.lobby_profile(id),
            LMsg::Avatar(id, h) => {
                if let Some(h) = h {
                    self.lobby.avatars.insert(id, h);
                }
                Task::none()
            }
            LMsg::Enable => {
                self.settings.lobby_mem = true;
                let s = self.settings.clone();
                let _ = clipforge_core::settings::save(&s);
                self.lobby_sync()
            }
            LMsg::Open(url) => {
                clipforge_core::util::open_url(&url);
                Task::none()
            }
        }
    }

    // ---------- view ----------

    /// Block under the header: match players, or an offer to turn memory reading on
    pub(crate) fn lobby_view<'a>(&'a self) -> Option<Element<'a, Msg>> {
        if !self.lobby_ranked() {
            return None;
        }
        if !self.settings.lobby_mem {
            return Some(self.lobby_offer());
        }
        let lb = &self.lobby;
        let l = &self.home.live;
        let me = self.pt.as_ref().map(|p| p.steamid.as_str()).unwrap_or("");
        let my_team = lb.players.iter().find(|p| p.steamid == me).map(|p| p.team.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| l.team.clone());
        let mine: Vec<&LobbyPlayer> = lb.players.iter().filter(|p| !my_team.is_empty() && p.team == my_team).collect();
        let enemy: Vec<&LobbyPlayer> = lb.players.iter().filter(|p| my_team.is_empty() || p.team != my_team).collect();
        let enemy_side = match my_team.as_str() {
            "CT" => "T",
            "T" => "CT",
            _ => "",
        };
        let party = parties(lb);
        let stars = standouts(lb);
        let (pa, pb) = (power(lb, &mine), power(lb, &enemy));
        let chance = if !mine.is_empty() && !enemy.is_empty() { win_chance(&pa, &pb) } else { None };
        let map = crate::home::map_name(&l.map);

        let status = if !lb.err.is_empty() {
            text(lb.err.clone()).font(MONO).size(11.5).color(col(if is_outdated(&lb.err) { DIM } else { RED }))
        } else if lb.done {
            text(t!("found {n} of {full} · memory is no longer read", n = lb.players.len(), full = FULL)).font(MONO).size(11.5).color(col(DIM))
        } else {
            text(t!("looking for players... {n} of {full}", n = lb.players.len(), full = FULL)).font(MONO).size(11.5).color(col(DIM))
        };
        let mut head = row![text(t!("MATCH PLAYERS")).font(MONO).size(11.2).color(col(TEAL)), status, space::horizontal()].spacing(14).align_y(iced::Alignment::Center);
        if lb.done {
            head = head.push(self.small_btn(H::Lobby(0), t!("re-read"), Msg::Lobby(LMsg::Reread)));
        }
        let mut body = column![head].spacing(14);
        if pa.prem_n + pa.elo_n + pb.prem_n + pb.elo_n > 0 {
            body = body.push(power_bar(&pa, &pb, chance));
        }
        let team_col = |title: &'static str, side: &str, list: &[&'a LobbyPlayer]| -> Element<'a, Msg> {
            let side_c = match side {
                "CT" => col(0x5d9cec),
                "T" => col(0xe8b84c),
                _ => col(DIM),
            };
            let mut t = row![text(title.to_uppercase()).font(MONO).size(10.5).color(col(DIM))].spacing(8).align_y(iced::Alignment::Center);
            if !side.is_empty() {
                t = t.push(text(side.to_string()).font(MONO_B).size(10.5).color(side_c));
            }
            let mut c = column![t].spacing(6);
            let ordered = group_parties(list, &party);
            for (i, p) in ordered.iter().enumerate() {
                c = c.push(self.player_card(p, i, &ordered, &party, stars.get(&p.steamid), me, &map));
            }
            if ordered.is_empty() {
                c = c.push(container(text(t!("nobody yet")).font(MONO).size(12).color(col(DIM))).padding([14, 12]));
            }
            c.width(Length::Fill).into()
        };
        // nobody will show up until the new offsets are out, so no empty teams either
        if !(lb.players.is_empty() && is_outdated(&lb.err)) {
            body = body.push(row![team_col(t!("your team"), &my_team, &mine), team_col(t!("opponents"), enemy_side, &enemy)].spacing(18));
        }
        Some(container(body).padding(Padding { top: 18.0, bottom: 18.0, left: 20.0, right: 20.0 }).width(Length::Fill).style(|_| card_style(1.0, 0.0)).into())
    }

    fn lobby_offer(&self) -> Element<'_, Msg> {
        let body = column![
            row![
                text(t!("MATCH PLAYERS")).font(MONO).size(11.2).color(col(ACC)),
                text(t!("experimental · off")).font(MONO).size(11.5).color(col(DIM)),
                space::horizontal(),
                self.small_btn(H::Lobby(1), t!("turn on"), Msg::Lobby(LMsg::Enable)),
            ]
            .spacing(14)
            .align_y(iced::Alignment::Center),
            text(t!("Names and SteamIDs of MM and Premier players are read from CS2 memory, levels come from Steam, Leetify and FACEIT. VAC ban risk: Valve may treat this as a cheat. Use at your own risk."))
                .size(13.5)
                .color(col(DIM)),
        ]
        .spacing(10);
        container(body).padding(Padding { top: 16.0, bottom: 16.0, left: 20.0, right: 20.0 }).width(Length::Fill).style(|_| card_style(1.0, 0.0)).into()
    }

    fn small_btn<'a>(&self, id: H, label: &'a str, msg: Msg) -> Element<'a, Msg> {
        let h = self.hv(id);
        let b = container(text(label).font(UI_M).size(12.5).color(mix(col(TEXT), Color::WHITE, h))).padding([5, 12]).style(move |_| container::Style {
            background: Some(Background::Color(white(0.03 + 0.04 * h))),
            border: Border { color: mix(col(LINE_HI), ca(ACC, 0.6), h), width: 1.0, radius: 9.0.into() },
            ..Default::default()
        });
        mouse_area(b).on_press(msg).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into()
    }

    #[allow(clippy::too_many_arguments)]
    fn player_card<'a>(
        &'a self,
        p: &'a LobbyPlayer,
        i: usize,
        list: &[&LobbyPlayer],
        party: &HashMap<String, Party>,
        stars: Option<&Vec<(&'static str, &'static str)>>,
        me: &str,
        map: &str,
    ) -> Element<'a, Msg> {
        let lb = &self.lobby;
        let pr = lb.prof(&p.steamid);
        let ready = pr.is_some();
        let is_me = p.steamid == me;
        let pt = party.get(&p.steamid);
        let hot_id = H::Player(pid(&p.steamid));
        let h = self.hv(hot_id);
        // hovering someone from a party lights up the whole party
        let party_hot = pt.is_some_and(|pt| list.iter().any(|x| party.get(&x.steamid).is_some_and(|y| y.id == pt.id) && self.hv(H::Player(pid(&x.steamid))) > 0.01));

        // party bar on the left: start, middle and end of the bracket
        let pc = pt.map(|pt| col(pt.color));
        let prev = i > 0 && pt.is_some_and(|pt| party.get(&list[i - 1].steamid).is_some_and(|y| y.id == pt.id));
        let next = pt.is_some_and(|pt| list.get(i + 1).is_some_and(|x| party.get(&x.steamid).is_some_and(|y| y.id == pt.id)));
        let bar = container(Space::new()).width(3).height(Length::Fill).style(move |_| container::Style {
            background: pc.map(|c| Background::Color(fade(c, if party_hot { 1.0 } else { 0.75 }))),
            border: Border {
                radius: iced::border::Radius { top_left: if prev { 0.0 } else { 2.0 }, top_right: if prev { 0.0 } else { 2.0 }, bottom_left: if next { 0.0 } else { 2.0 }, bottom_right: if next { 0.0 } else { 2.0 } },
                ..Default::default()
            },
            shadow: sh(Shadow { color: pc.map_or(Color::TRANSPARENT, |c| fade(c, if party_hot { 0.7 } else { 0.0 })), offset: Vector::ZERO, blur_radius: 8.0 }),
            ..Default::default()
        });

        let bar: Element<Msg> = match pt {
            Some(pt) => tip(bar, t!("Steam friends: most likely queued together ({n})", n = pt.n)),
            None => bar.into(),
        };

        let ava: Element<Msg> = match lb.avatars.get(&p.steamid) {
            Some(img) => image(img.clone()).width(36).height(36).border_radius(9.0).into(),
            None => container(text(p.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or("?".into())).font(UI_M).size(15).color(col(DIM)))
                .width(36)
                .height(36)
                .center_x(36)
                .center_y(36)
                .style(|_| container::Style { background: Some(Background::Color(white(0.06))), border: Border { radius: 9.0.into(), ..Default::default() }, ..Default::default() })
                .into(),
        };

        let name_c = if is_me { col(TEAL) } else { Color::WHITE };
        let mut who = row![text(if p.name.is_empty() { p.steamid.clone() } else { p.name.clone() }).font(UI_M).size(14).color(name_c).wrapping(text::Wrapping::None)]
            .spacing(6)
            .align_y(iced::Alignment::Center);
        if let Some(c) = pr.map(|x| x.country.as_str()).filter(|c| c.len() == 2) {
            who = who.push(text(c.to_uppercase()).font(MONO_B).size(9.5).color(col(DIM)));
        }
        let sus = suspicion(pr, p);
        if !sus.is_empty() {
            let tag = container(text("⚠").size(11).color(col(0x07090d))).padding([0, 4]).style(|_| container::Style {
                background: Some(Background::Color(col(WARN))),
                border: Border { radius: 4.0.into(), ..Default::default() },
                ..Default::default()
            });
            who = who.push(tip(tag, sus.join("\n")));
        }
        for (label, hint) in stars.map(|v| v.as_slice()).unwrap_or(&[]) {
            let tag = container(text(*label).font(MONO).size(9.5).color(col(TEXT))).padding([1, 5]).style(|_| container::Style {
                background: Some(Background::Color(white(0.08))),
                border: Border { color: white(0.13), width: 1.0, radius: 4.0.into() },
                ..Default::default()
            });
            who = who.push(tip(tag, hint.to_string()));
        }
        let st = pr.and_then(|x| x.stat.as_ref());
        let stat: Element<Msg> = if !ready {
            text(t!("loading...")).font(MONO).size(11).color(col(DIM)).into()
        } else if let Some(st) = st {
            let (src, sc) = match st.source.as_str() {
                "faceit" => ("FACEIT", 0xff6309),
                "premier" => ("PREMIER", 0xc166ff),
                _ => ("MM", 0x8cc6ff),
            };
            let line = row![
                container(text(src).font(MONO_B).size(9).color(col(sc))).padding([0, 4]).style(move |_| container::Style { border: Border { color: ca(sc, 0.4), width: 1.0, radius: 3.0.into() }, ..Default::default() }),
                text(stat_line(st, map)).font(MONO).size(11).color(col(DIM)).wrapping(text::Wrapping::None),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center);
            tip(line, stat_hint(st, map))
        } else {
            text(t!("no data")).font(MONO).size(11).color(col(DIM)).into()
        };

        // Premier: from the game if it showed it, otherwise from Leetify; the game's forecast next to it
        let prem = premier_of(p, pr);
        let prem_box: Element<Msg> = match prem {
            Some(r) => {
                let c = col(tier(r));
                let badge = container(text(fmt_premier(r)).font(MONO_B).size(12.5).color(c)).padding([3, 8]).style(move |_| container::Style {
                    background: Some(Background::Color(fade(c, 0.12))),
                    border: Border { color: fade(c, 0.5), width: 1.0, radius: 6.0.into() },
                    ..Default::default()
                });
                let from = if game_rating(p).is_some() {
                    t!("Premier rating from the game, wins: {n}", n = p.live.as_ref().map_or(0, |l| l.wins))
                } else {
                    t!("Premier rating (Leetify)").to_string()
                };
                let mut c2 = column![tip(badge, from)].spacing(2).align_x(iced::Alignment::End);
                if let Some((w, lo, t)) = forecast(p) {
                    let fc = row![text(signed(w)).font(MONO_B).size(10).color(col(TEAL)), text(signed(lo)).font(MONO_B).size(10).color(col(RED))].spacing(5);
                    c2 = c2.push(tip(fc, t!("Game forecast: win {w}, loss {l}, tie {t}", w = signed(w), l = signed(lo), t = signed(t))));
                }
                c2.into()
            }
            None => tip(text("—").font(MONO).size(13).color(col(LINE_HI)), t!("no Premier rating in game or on Leetify").into()),
        };
        let fc: Element<Msg> = match pr.and_then(|x| x.faceit) {
            Some(lv) => {
                let c = col(faceit_color(lv));
                let level = container(text(lv.to_string()).font(MONO_B).size(11).color(c)).width(22).height(22).center_x(22).center_y(22).style(move |_| container::Style {
                    border: Border { color: c, width: 2.0, radius: 11.0.into() },
                    ..Default::default()
                });
                let mut r = row![level].spacing(6).align_y(iced::Alignment::Center);
                if let Some(e) = pr.and_then(|x| x.faceit_elo) {
                    r = r.push(text(e.to_string()).font(MONO_B).size(11.5).color(col(TEXT)));
                }
                r.into()
            }
            None => tip(text("—").font(MONO).size(13).color(col(LINE_HI)), t!("no FACEIT account").into()),
        };

        let body = row![
            bar,
            ava,
            column![who, stat].spacing(3).width(Length::Fill),
            container(prem_box).width(84).align_x(iced::Alignment::End),
            container(fc).width(70).align_x(iced::Alignment::End),
        ]
        .spacing(11)
        .align_y(iced::Alignment::Center)
        .height(52);
        let bgc = if is_me { ca(0x6ee7c8, 0.08) } else { white(0.02 + 0.035 * h.max(if party_hot { 0.6 } else { 0.0 })) };
        let card = container(body).padding(Padding { left: 6.0, right: 12.0, ..Padding::ZERO }).style(move |_| container::Style {
            background: Some(Background::Color(bgc)),
            border: Border { color: col(LINE), width: 1.0, radius: 10.0.into() },
            ..Default::default()
        });
        let ping = p.live.as_ref().map(|l| l.ping).filter(|&x| x > 0);
        let card = tip(card, ping.map_or(t!("Open Steam profile").into(), |x| t!("Open Steam profile\nping {x}", x)));
        mouse_area(card)
            .on_press(Msg::Lobby(LMsg::Open(format!("https://steamcommunity.com/profiles/{}", p.steamid))))
            .on_enter(Msg::Hover(hot_id, true))
            .on_exit(Msg::Hover(hot_id, false))
            .interaction(mouse::Interaction::Pointer)
            .into()
    }
}

/// Hover hint
pub(crate) fn tip<'a>(e: impl Into<Element<'a, Msg>>, hint: String) -> Element<'a, Msg> {
    tooltip(
        e,
        container(text(hint).size(12.5).color(col(TEXT))).padding([6, 10]).style(|_| container::Style {
            background: Some(Background::Color(col(0x1b1b23))),
            border: Border { color: col(LINE_HI), width: 1.0, radius: 8.0.into() },
            shadow: sh(Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.4), offset: Vector::new(0.0, 6.0), blur_radius: 16.0 }),
            ..Default::default()
        }),
        tooltip::Position::Top,
    )
    .gap(6)
    .into()
}

fn power_bar<'a>(a: &Power, b: &Power, chance: Option<f64>) -> Element<'a, Msg> {
    let side = |p: &Power, end: bool| -> Element<'a, Msg> {
        let mut r = row![].spacing(14);
        if let Some(x) = p.prem {
            r = r.push(row![text(fmt_n(x)).font(MONO_B).size(13).color(Color::WHITE), text(t!(" premier")).size(12.5).color(col(DIM))].align_y(iced::Alignment::Center));
        }
        if let Some(x) = p.elo {
            r = r.push(row![text(fmt_n(x)).font(MONO_B).size(13).color(Color::WHITE), text(t!(" elo")).size(12.5).color(col(DIM))].align_y(iced::Alignment::Center));
        }
        container(r).width(Length::FillPortion(3)).align_x(if end { iced::Alignment::End } else { iced::Alignment::Start }).into()
    };
    let mid: Element<Msg> = match chance {
        Some(c) => {
            let pct = (c * 100.0).round() as u16;
            let bar = row![
                container(Space::new()).width(Length::FillPortion(pct.max(1))).height(6).style(|_| container::Style { background: Some(Background::Color(col(TEAL))), ..Default::default() }),
                container(Space::new()).width(Length::FillPortion((100 - pct).max(1))).height(6).style(|_| container::Style { background: Some(Background::Color(ca(0xe8484d, 0.35))), ..Default::default() }),
            ];
            column![
                container(bar).style(|_| container::Style { border: Border { radius: 3.0.into(), ..Default::default() }, ..Default::default() }),
                text(t!("chances {a}% : {b}%", a = pct, b = 100 - pct)).font(MONO).size(11).color(col(TEXT)),
            ]
            .spacing(5)
            .align_x(iced::Alignment::Center)
            .into()
        }
        None => text(t!("not enough data for chances")).font(MONO).size(11).color(col(DIM)).into(),
    };
    row![side(a, false), container(mid).width(Length::FillPortion(4)).center_x(Length::FillPortion(4)), side(b, true)].spacing(16).align_y(iced::Alignment::Center).into()
}

fn pid(steamid: &str) -> u64 {
    steamid.parse().unwrap_or(0)
}
