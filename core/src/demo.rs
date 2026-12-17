// Demo parsing: kills from scripts/parse.cjs → moment clips. Every round of every player gets a score and tags (clutches, opening kills, wallbangs,
// no-scopes, multikill speed, eco, ninja defuses). Clips are multikills, won clutches and single
// frags if they're actually pretty.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

pub const TICKRATE: f64 = 64.0;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Clip {
    pub steamid: String,
    pub name: String,
    pub slot: Option<u32>,
    pub round: u32,
    pub kills: u32,
    pub hs: u32,
    pub score: u32,
    /// ace, clutch, multi, skill
    pub kind: String,
    /// tags are data ("3K", "clutch 1v2", "wallbang"…), see norm_tag
    pub tags: Vec<String>,
    pub clutch: u32,
    pub start: i64,
    pub end: i64,
    pub kill_ticks: Vec<i64>,
    pub raw_ticks: Vec<i64>,
    pub victims: Vec<String>,
    pub hs_ticks: Vec<i64>,
    /// the player's gun shots inside the clip (shake on shots)
    #[serde(default)]
    pub shot_ticks: Vec<i64>,
    pub ends_round: bool,
    pub respawn: Option<i64>,
    pub next_start: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct Player {
    pub id: String,
    pub name: String,
    pub kills: u32,
    pub slot: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub team: i64,
    pub slot: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hurt {
    pub steamid: String,
    pub victim: String,
    pub tick: i64,
    pub dmg: i64,
    pub head: bool,
}

/// What the demo "fixed" by itself (scripts/fixdemo.cjs): the FACEIT chicken and broken text
#[derive(Debug, Clone, Default)]
pub struct Fixed {
    pub error: Option<String>,
    pub crash: Vec<String>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Parsed {
    pub path: String,
    pub size: u64,
    pub players: Vec<Player>,
    pub roster: Vec<Member>,
    pub clips: Vec<Clip>,
    pub hurts: Vec<Hurt>,
    pub max_round: u32,
    pub fixed: Option<Fixed>,
}

// ---------- JSON helpers ----------

/// steamid as a string; null and empty become ""
fn sid(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}
fn num(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.parse().unwrap_or(0.0),
        Value::Bool(b) => *b as i64 as f64,
        _ => 0.0,
    }
}
fn int(v: &Value) -> i64 {
    num(v) as i64
}
fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Null => false,
        _ => true,
    }
}
fn team(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
}
fn arr(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], |a| a.as_slice())
}

// ---------- scores ----------

const P_KILL: u32 = 10;
const P_HS: u32 = 4;
const P_WALL: u32 = 8;
const P_SMOKE: u32 = 6;
const P_NOSCOPE: u32 = 12;
const P_AIR: u32 = 8;
const P_BLIND: u32 = 10;
const P_KNIFE: u32 = 15;
const P_TASER: u32 = 10;
const P_LONG: u32 = 5;
const P_COLLAT: u32 = 15;
const P_FAST: u32 = 14;
const P_QUICK: u32 = 7;
const P_ALL_HS: u32 = 10;
const P_OPENING: u32 = 5;
const P_CLUTCH_PER_ENEMY: u32 = 20;
const P_CLUTCH_TRY: u32 = 4;
const P_ECO: u32 = 5;
const P_PISTOL: u32 = 4;
const P_DECISIVE: u32 = 10;
const P_NINJA: u32 = 25;
const P_DEFUSE: u32 = 5;
const SINGLE_MIN: u32 = 22;

fn multi_pts(n: usize) -> u32 {
    match n.min(5) {
        2 => 8,
        3 => 22,
        4 => 45,
        5 => 90,
        _ => 0,
    }
}

/// Saved tags (badges, reels) may be stored translated. This brings any tag to its English key,
/// numbers included.
pub fn norm_tag(t: &str) -> String {
    for tpl in ["clutch 1v{n}", "{v} m", "in {v} s"] {
        if let Some(en) = crate::i18n::untranslate(tpl, t) {
            return en;
        }
    }
    crate::i18n::to_en(t).to_string()
}

/// Tag text for the UI in the current language
pub fn tag_label(t: &str) -> String {
    let t = norm_tag(t);
    if let Some(n) = t.strip_prefix("clutch 1v") {
        return t!("clutch 1v{n}", n);
    }
    if let Some(v) = t.strip_suffix(" m") {
        return t!("{v} m", v);
    }
    if let Some(v) = t.strip_prefix("in ").and_then(|r| r.strip_suffix(" s")) {
        return t!("in {v} s", v);
    }
    crate::i18n::tr_any(&t).to_string()
}

/// Tiers: (threshold, id, name)
pub const TIERS: [(u32, &str, &str); 5] = [(130, "legend", "Legend"), (80, "epic", "Epic"), (45, "top", "Top"), (25, "good", "Good"), (0, "ok", "Regular")];
pub fn tier_of(score: u32) -> (u32, &'static str, &'static str) {
    let t = *TIERS.iter().find(|t| score >= t.0).unwrap_or(&TIERS[4]);
    (t.0, t.1, crate::i18n::tr(t.2))
}

fn wname(w: &Value) -> String {
    let s = match w {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    s.strip_prefix("weapon_").map(str::to_string).unwrap_or(s)
}
fn is_sniper(w: &str) -> bool {
    ["awp", "ssg08", "scar20", "g3sg1"].iter().any(|s| w.contains(s))
}
fn is_knife(w: &str) -> bool {
    w.contains("knife") || w.contains("bayonet")
}

struct Snap {
    team: i64,
    equip: f64,
    score: Option<f64>,
}
struct RoundCtx {
    start: i64,
    players: Vec<(String, Snap)>,
}

fn snap_of(r: &Value) -> RoundCtx {
    RoundCtx {
        start: int(&r["start"]),
        players: arr(&r["players"])
            .iter()
            .map(|p| (sid(&p["id"]), Snap { team: int(&p["team"]), equip: num(&p["equip"]), score: p["score"].as_f64() }))
            .collect(),
    }
}

struct Kill {
    tick: i64,
    victim: String,
    hs: bool,
    wall: bool,
    smoke: bool,
    noscope: bool,
    air: bool,
    blind: bool,
    knife: bool,
    taser: bool,
    dist: f64,
    opening: bool,
    left: Option<usize>,
}

struct Mover {
    id: String,
    name: String,
    team: Option<i64>,
    kills: Vec<Kill>,
    defuse: Option<(i64, bool)>,
}

/// One decimal with halves rounded up (Rust rounds to even: 0.25 → "0.2" instead of "0.3").
/// Seconds here are ticks / 64, ten times that is exact in a double.
fn js_fixed1(x: f64) -> String {
    format!("{:.1}", (x * 10.0).round() / 10.0)
}

pub fn build_moments(raw: &Value, before: f64, after: f64) -> Vec<Clip> {
    let tr = TICKRATE;
    let all_rounds = arr(&raw["rounds"]);
    let rounds: Vec<(u32, RoundCtx)> = all_rounds.iter().filter(|r| !r["round"].is_null()).map(|r| (int(&r["round"]) as u32, snap_of(r))).collect();
    let end_snap = all_rounds.iter().find(|r| r["round"].is_null()).map(snap_of);
    let by_num: HashMap<u32, &RoundCtx> = rounds.iter().map(|(n, r)| (*n, r)).collect();
    let last_round = rounds.iter().map(|r| r.0).max().unwrap_or(0);
    let half = 13;

    let score_of = |snap: Option<&RoundCtx>, id: &str| snap.and_then(|s| s.players.iter().find(|p| p.0 == id)).and_then(|p| p.1.score);
    let won_round = |r: u32, id: &str| -> Option<bool> {
        let a = score_of(by_num.get(&r).copied(), id)?;
        let b = score_of(by_num.get(&(r + 1)).copied().or(end_snap.as_ref()), id)?;
        Some(b > a)
    };

    // deaths by round (round order as in a JS Map: by first appearance)
    let mut order: Vec<u32> = Vec::new();
    let mut deaths_by: HashMap<u32, Vec<&Value>> = HashMap::new();
    for d in arr(&raw["events"]) {
        let r = (int(&d["total_rounds_played"]) + 1) as u32;
        let st = by_num.get(&r);
        if !rounds.is_empty() && st.is_none_or(|st| int(&d["tick"]) < st.start) {
            continue;
        }
        deaths_by.entry(r).or_insert_with(|| {
            order.push(r);
            Vec::new()
        });
        deaths_by.get_mut(&r).unwrap().push(d);
    }

    let respawns: Vec<i64> = arr(&raw["respawns"]).iter().map(int).collect();
    let mut moments = Vec::new();
    for r in order {
        let mut list = deaths_by.remove(&r).unwrap_or_default();
        list.sort_by_key(|d| int(&d["tick"]));
        let st = by_num.get(&r).copied();
        let players: &[(String, Snap)] = st.map_or(&[], |s| s.players.as_slice());
        let team_of: HashMap<&str, i64> = players.iter().map(|p| (p.0.as_str(), p.1.team)).collect();
        let equip_of: HashMap<&str, f64> = players.iter().map(|p| (p.0.as_str(), p.1.equip)).collect();
    // alive per side (insertion order matters: a clutch needs the single one left)
        let mut alive: HashMap<i64, Vec<String>> = HashMap::from([(2, vec![]), (3, vec![])]);
        for p in players {
            if p.1.team == 2 || p.1.team == 3 {
                let v = alive.get_mut(&p.1.team).unwrap();
                if !v.contains(&p.0) {
                    v.push(p.0.clone());
                }
            }
        }
        let other = |t: i64| if t == 2 { 3 } else { 2 };
        let mut clutch: HashMap<i64, (String, usize, i64)> = HashMap::new();
        let mut per: Vec<Mover> = Vec::new();
        let mut opened = false;

        for d in &list {
            let victim = sid(&d["user_steamid"]);
            let attacker = sid(&d["attacker_steamid"]);
            let vt = team_of.get(victim.as_str()).copied().or_else(|| team(&d["user_team_num"]));
            let at = team_of.get(attacker.as_str()).copied().or_else(|| team(&d["attacker_team_num"]));
            if let Some(v) = vt.and_then(|t| alive.get_mut(&t)) {
                v.retain(|x| *x != victim);
            }
            let real = !attacker.is_empty() && attacker != "0" && attacker != victim && at != vt;
            if real {
                let w = wname(&d["weapon"]);
                let k = Kill {
                    tick: int(&d["tick"]),
                    victim: victim.clone(),
                    hs: truthy(&d["headshot"]),
                    wall: num(&d["penetrated"]) > 0.0,
                    smoke: truthy(&d["thrusmoke"]),
                    noscope: truthy(&d["noscope"]) && is_sniper(&w),
                    air: truthy(&d["attackerinair"]),
                    blind: truthy(&d["attackerblind"]),
                    knife: is_knife(&w),
                    taser: w.contains("taser"),
                    dist: num(&d["distance"]),
                    opening: !opened,
                    left: st.and(vt).and_then(|t| alive.get(&t)).map(|v| v.len()),
                };
                opened = true;
                let i = match per.iter().position(|m| m.id == attacker) {
                    Some(i) => i,
                    None => {
                        let name = d["attacker_name"].as_str().unwrap_or("").to_string();
                        per.push(Mover { id: attacker.clone(), name, team: at, kills: vec![], defuse: None });
                        per.len() - 1
                    }
                };
                per[i].kills.push(k);
            }
    // clutch: the player is the last one alive on their side
            if st.is_some() {
                let tick = int(&d["tick"]);
                for t in [2, 3] {
                    if !clutch.contains_key(&t) && alive[&t].len() == 1 && !alive[&other(t)].is_empty() {
                        clutch.insert(t, (alive[&t][0].clone(), alive[&other(t)].len(), tick));
                    }
                }
            }
        }

    // defuse: "ninja" if terrorists are still alive
        let next = by_num.get(&(r + 1)).map(|s| s.start);
        if let Some(st) = st {
            for df in arr(&raw["defuses"]) {
                let tick = int(&df["tick"]);
                if tick < st.start || next.is_some_and(|n| tick >= n) {
                    continue;
                }
                let mut t_alive: HashSet<&str> = st.players.iter().filter(|p| p.1.team == 2).map(|p| p.0.as_str()).collect();
                for d in &list {
                    if int(&d["tick"]) <= tick {
                        let u = sid(&d["user_steamid"]);
                        t_alive.remove(u.as_str());
                    }
                }
                let id = sid(&df["id"]);
                let i = match per.iter().position(|m| m.id == id) {
                    Some(i) => i,
                    None => {
                        per.push(Mover { id: id.clone(), name: String::new(), team: team_of.get(id.as_str()).copied(), kills: vec![], defuse: None });
                        per.len() - 1
                    }
                };
                per[i].defuse = Some((tick, !t_alive.is_empty()));
            }
        }

        for m in per {
            let ks = &m.kills;
            let n = ks.len();
            let mut s: u32 = 0;
            let mut tags: Vec<String> = Vec::new();
            let mut add = |s: &mut u32, pts: u32, tag: Option<String>| {
                *s += pts;
                if let Some(t) = tag {
                    if !tags.contains(&t) {
                        tags.push(t);
                    }
                }
            };
            for k in ks {
                s += P_KILL;
                if k.hs {
                    s += P_HS;
                }
                if k.wall {
                    add(&mut s, P_WALL, Some("wallbang".into()));
                }
                if k.smoke {
                    add(&mut s, P_SMOKE, Some("through smoke".into()));
                }
                if k.noscope {
                    add(&mut s, P_NOSCOPE, Some("no-scope".into()));
                }
                if k.air {
                    add(&mut s, P_AIR, Some("jumping".into()));
                }
                if k.blind {
                    add(&mut s, P_BLIND, Some("while blind".into()));
                }
                if k.knife {
                    add(&mut s, P_KNIFE, Some("knife kills".into()));
                }
                if k.taser {
                    add(&mut s, P_TASER, Some("zeus".into()));
                }
            }
            let far = ks.iter().map(|k| k.dist).fold(0.0, f64::max);
            if far >= 40.0 {
        add(&mut s, P_LONG, Some(format!("{} m", far.round() as i64)));
            }
            if ks.windows(2).any(|w| w[1].tick - w[0].tick <= 1) {
                add(&mut s, P_COLLAT, Some("collateral".into()));
            }
            if n >= 2 {
                s += multi_pts(n);
                let span = (ks[n - 1].tick - ks[0].tick) as f64 / tr;
                if span <= 3.0 {
        add(&mut s, P_FAST, Some(format!("in {} s", js_fixed1(span))));
                } else if span <= 6.0 {
        add(&mut s, P_QUICK, Some(format!("in {} s", js_fixed1(span))));
                }
            }
            let hs = ks.iter().filter(|k| k.hs).count();
            if n >= 3 && hs == n {
                add(&mut s, P_ALL_HS, Some("all headshots".into()));
            }
            if ks.first().is_some_and(|k| k.opening) {
                add(&mut s, P_OPENING, Some("opening kill".into()));
            }

            let cl = m.team.and_then(|t| clutch.get(&t)).filter(|c| c.0 == m.id).cloned();
            let won = won_round(r, &m.id) == Some(true);
            let mut clutch_won = false;
            if let Some(cl) = &cl {
                let after_n = ks.iter().filter(|k| k.tick >= cl.2).count() as u32;
                if won {
                    clutch_won = true;
        add(&mut s, P_CLUTCH_PER_ENEMY * cl.1 as u32, Some(format!("clutch 1v{}", cl.1)));
                } else if after_n > 0 {
                    s += P_CLUTCH_TRY * after_n;
                }
            }
            let me = equip_of.get(m.id.as_str()).copied().unwrap_or(0.0);
            let enemies: Vec<f64> = players.iter().filter(|p| p.1.team != 0 && Some(p.1.team) != m.team && (p.1.team == 2 || p.1.team == 3)).map(|p| p.1.equip).collect();
            let enemy_avg = if enemies.is_empty() { 0.0 } else { enemies.iter().sum::<f64>() / enemies.len() as f64 };
            if n > 0 && me > 0.0 && me <= 1500.0 && enemy_avg >= 3500.0 {
                add(&mut s, P_ECO * n as u32, Some("eco".into()));
            }
            if (r == 1 || r == half) && n >= 2 {
                add(&mut s, P_PISTOL, Some("pistol round".into()));
            }
            if r == last_round && won {
                add(&mut s, P_DECISIVE, Some("deciding round".into()));
            }
            if let Some((_, ninja)) = m.defuse {
                add(&mut s, if ninja { P_NINJA } else { P_DEFUSE }, ninja.then(|| "ninja defuse".into()));
            }

            let ninja = m.defuse.is_some_and(|d| d.1);
            if !(n >= 2 || clutch_won || ninja || (n == 1 && s >= SINGLE_MIN)) {
                continue;
            }
            let kind = if n >= 5 {
                "ace"
            } else if clutch_won {
                "clutch"
            } else if n >= 2 {
                "multi"
            } else if ninja {
                "clutch"
            } else {
                "skill"
            };
            let lead = if n >= 5 { Some("ACE".to_string()) } else if n >= 2 { Some(format!("{n}K")) } else { None };
            let ticks: Vec<i64> = ks.iter().map(|k| k.tick).collect();
            let mut from = f64::INFINITY;
            for t in &ticks {
                from = from.min(*t as f64);
            }
            if let Some((dt, _)) = m.defuse {
                from = from.min(dt as f64 - 6.0 * tr);
            }
            if let (Some(cl), true) = (&cl, clutch_won) {
                from = from.min(cl.2 as f64 - tr);
            }
            let mut to = f64::NEG_INFINITY;
            for t in &ticks {
                to = to.max(*t as f64);
            }
            if let Some((dt, _)) = m.defuse {
                to = to.max(dt as f64);
            }
            let next_start = by_num.get(&(r + 1)).map(|s| s.start);
            let mut kill_ticks = ticks.clone();
            kill_ticks.sort();
            let mut all_tags = Vec::new();
            if let Some(l) = lead {
                all_tags.push(l);
            }
            all_tags.extend(tags);
            moments.push(Clip {
                steamid: m.id.clone(),
                name: m.name.clone(),
                slot: None,
                round: r,
                kills: n as u32,
                hs: hs as u32,
                score: s,
                kind: kind.into(),
                tags: all_tags,
                clutch: if clutch_won { cl.as_ref().map_or(0, |c| c.1 as u32) } else { 0 },
                start: (from - before * tr).round().max(0.0) as i64,
                end: (to + after * tr).round() as i64,
                kill_ticks,
                raw_ticks: ticks.clone(),
                victims: ks.iter().map(|k| k.victim.clone()).collect(),
                hs_ticks: ks.iter().filter(|k| k.hs).map(|k| k.tick).collect(),
                shot_ticks: vec![],
                ends_round: ks.last().is_some_and(|k| k.left == Some(0)) || clutch_won || m.defuse.is_some(),
                respawn: respawns.iter().copied().find(|t| (*t as f64) > to && next_start.is_none_or(|n| *t < n)),
                next_start,
            });
        }
    }
    moments.sort_by_key(|m| m.start);
    moments
}

/// Parsed demo: players, roster, clips, hits
pub fn from_raw(path: &str, raw: &Value, before: f64, after: f64) -> Parsed {
    let tr = TICKRATE;
    let roster: Vec<Member> = arr(&raw["players"])
        .iter()
        .map(|p| Member { id: sid(&p["steamid"]), name: p["name"].as_str().unwrap_or("").to_string(), team: int(&p["team_number"]), slot: int(&p["slot"]) as u32 })
        .collect();
    let slot_of: HashMap<&str, u32> = roster.iter().map(|p| (p.id.as_str(), p.slot)).collect();
    let name_of: HashMap<&str, &str> = roster.iter().map(|p| (p.id.as_str(), p.name.as_str())).collect();

    struct Group {
        id: String,
        name: String,
        round: u32,
        ticks: Vec<i64>,
        hs: u32,
        hs_ticks: Vec<i64>,
        victims: Vec<String>,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut gidx: HashMap<(String, u32), usize> = HashMap::new();
    let mut players: Vec<Player> = Vec::new();
    for k in arr(&raw["events"]) {
        let id = sid(&k["attacker_steamid"]);
        if id.is_empty() || id == "0" || id == sid(&k["user_steamid"]) {
            continue;
        }
        let round = (int(&k["total_rounds_played"]) + 1) as u32;
        let name = k["attacker_name"].as_str().unwrap_or("").to_string();
        let i = *gidx.entry((id.clone(), round)).or_insert_with(|| {
            groups.push(Group { id: id.clone(), name: name.clone(), round, ticks: vec![], hs: 0, hs_ticks: vec![], victims: vec![] });
            groups.len() - 1
        });
        let g = &mut groups[i];
        let tick = int(&k["tick"]);
        g.ticks.push(tick);
        g.victims.push(sid(&k["user_steamid"]));
        if truthy(&k["headshot"]) {
            g.hs += 1;
            g.hs_ticks.push(tick);
        }
        match players.iter_mut().find(|p| p.id == id) {
            Some(p) => p.kills += 1,
            None => players.push(Player { id: id.clone(), name, kills: 1, slot: slot_of.get(id.as_str()).copied() }),
        }
    }

    let smart = !arr(&raw["rounds"]).is_empty();
    let mut clips: Vec<Clip> = if smart {
        build_moments(raw, before, after)
    } else {
        // old demo without round data: rounds with 2+ kills
        let mut v: Vec<Clip> = groups
            .iter()
            .filter(|g| g.ticks.len() >= 2)
            .map(|g| {
                let n = g.ticks.len() as u32;
                let mut kt = g.ticks.clone();
                kt.sort();
                Clip {
                    steamid: g.id.clone(),
                    name: g.name.clone(),
                    round: g.round,
                    kills: n,
                    hs: g.hs,
                    score: n * 15,
                    kind: if n >= 5 { "ace" } else { "multi" }.into(),
                    tags: vec![format!("{n}K")],
                    start: (kt[0] - (before * tr).round() as i64).max(0),
                    end: kt[kt.len() - 1] + (after * tr).round() as i64,
                    kill_ticks: kt,
                    raw_ticks: g.ticks.clone(),
                    victims: g.victims.clone(),
                    hs_ticks: g.hs_ticks.clone(),
                    ..Clip::default()
                }
            })
            .collect();
        v.sort_by_key(|c| c.start);
        v
    };
    // gun shots by player: weapon_fire is [tick, steamid, gun]; old caches have no third field
    let mut fires: HashMap<String, Vec<i64>> = HashMap::new();
    for f in arr(&raw["fires"]) {
        if f[2].as_i64().unwrap_or(1) != 0 {
            fires.entry(sid(&f[1])).or_default().push(int(&f[0]));
        }
    }
    for c in &mut clips {
        c.shot_ticks = fires.get(&c.steamid).map(|v| v.iter().copied().filter(|t| (c.start..=c.end).contains(t)).collect()).unwrap_or_default();
        c.shot_ticks.sort();
        c.slot = slot_of.get(c.steamid.as_str()).copied();
        if c.name.is_empty() {
            c.name = name_of.get(c.steamid.as_str()).map(|s| s.to_string()).unwrap_or_default();
        }
    }

    // hits: damage within one tick (shotgun, wallbang) adds up into one number
    let mut hurts: Vec<Hurt> = Vec::new();
    let mut hidx: HashMap<(String, i64, String), usize> = HashMap::new();
    for h in arr(&raw["hurts"]) {
        let id = sid(&h["attacker_steamid"]);
        let victim = sid(&h["user_steamid"]);
        if id.is_empty() || id == "0" || id == victim {
            continue;
        }
        let tick = int(&h["tick"]);
        let head = h["hitgroup"] == 1 || h["hitgroup"] == "head";
        let dmg = int(&h["dmg_health"]);
        match hidx.get(&(id.clone(), tick, victim.clone())) {
            Some(&i) => {
                hurts[i].dmg += dmg;
                hurts[i].head |= head;
            }
            None => {
                hidx.insert((id.clone(), tick, victim.clone()), hurts.len());
                hurts.push(Hurt { steamid: id, victim, tick, dmg, head });
            }
        }
    }
    for h in &mut hurts {
        h.dmg = h.dmg.min(100);
    }

    players.sort_by(|a, b| b.kills.cmp(&a.kills));
    let fixed = raw.get("fixed").filter(|f| !f.is_null()).map(|f| Fixed {
        error: f["error"].as_str().map(str::to_string),
        crash: arr(&f["crash"]).iter().filter_map(|c| c.as_str().map(str::to_string)).collect(),
        text: match &f["text"] {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            v => Some(v.to_string()),
        },
    });
    Parsed {
        path: path.to_string(),
        size: raw["size"].as_u64().unwrap_or(0),
        max_round: groups.iter().map(|g| g.round).max().unwrap_or(0).max(24),
        players,
        roster,
        clips,
        hurts,
        fixed,
    }
}

/// Parses a whole demo (node + parse.cjs, ~2 s per 150 MB). The script fixes a broken FACEIT demo in place.
pub fn parse(path: &str, before: f64, after: f64) -> Result<Parsed, String> {
    let out = crate::node::run("parse.cjs", &[path])?;
    let raw: Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
    Ok(from_raw(path, &raw, before, after))
}

/// Parse error in plain words: truncated data means a broken or partially downloaded file
pub fn error_text(path: &str, e: &str) -> String {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let l = e.to_lowercase();
    if ["malformed", "unexpected end", "eof", "truncat"].iter().any(|w| l.contains(w)) {
        t!("{file}: the demo file is damaged or not fully downloaded ({e}). Download it again.", file, e)
    } else {
        format!("{file}: {e}")
    }
}

impl Fixed {
    pub fn text(&self) -> String {
        if let Some(e) = &self.error {
            return t!("the demo is broken (FACEIT chicken) but couldn't be fixed: {e}. Close CS2 and open the demo again.", e);
        }
        let mut parts = Vec::new();
        if !self.crash.is_empty() {
            parts.push(if self.crash.iter().any(|c| c == "CChicken") {
                t!("a pet chicken on the first tick made CS2 crash on playdemo").to_string()
            } else {
                t!("{list} baseline on the first tick made CS2 crash on playdemo", list = self.crash.join(", "))
            });
        }
        if let Some(t) = &self.text {
            parts.push(t!("broken text in events: {t}", t));
        }
        t!("🐔 The demo was broken and has been fixed: {list}. Gameplay is unchanged.", list = parts.join("; "))
    }
}

// ---------- match dossier (scripts/info.cjs) ----------

/// Dossier version: older ones get recomputed
pub const INFO_V: u64 = 2;

fn info_file(path: &str) -> PathBuf {
    // case-insensitive FNV-1a of the path: the cache file name
    let mut h: u64 = 0xcbf29ce484222325;
    for b in path.to_lowercase().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    crate::util::data_dir().join("info").join(format!("{h:016x}.json"))
}

/// Dossier from cache: ours or the imported cf-info:<path> one
pub fn cached_info(path: &str) -> Option<Value> {
    if let Ok(raw) = std::fs::read(info_file(path)) {
        return serde_json::from_slice(&raw).ok();
    }
    let v: Value = serde_json::from_str(&crate::settings::legacy(&format!("cf-info:{path}"))?).ok()?;
    save_info(path, &v);
    Some(v)
}

pub fn save_info(path: &str, v: &Value) {
    let f = info_file(path);
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(json) = serde_json::to_vec(v) {
        let _ = std::fs::write(f, json);
    }
}

/// Dossier from cache if it's the current version, otherwise parse (~3 s) and cache it
pub fn info(path: &str) -> Result<Value, String> {
    if let Some(v) = cached_info(path).filter(|v| v["v"].as_u64() == Some(INFO_V)) {
        return Ok(v);
    }
    let out = crate::node::run("info.cjs", &[path])?;
    let mut v: Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
    v["v"] = INFO_V.into();
    save_info(path, &v);
    Ok(v)
}

/// Short dossier summary for the archive: map, source, duration, score
pub fn summary(i: &Value) -> crate::archive::Info {
    let teams = arr(&i["teams"]);
    crate::archive::Info {
        map: i["map"].as_str().unwrap_or("").into(),
        source: i["source"].as_str().unwrap_or("").into(),
        match_sec: i["matchSec"].as_f64().map(|s| s.round() as u64),
        score: if teams.len() >= 2 { format!("{}:{}", int(&teams[0]["score"]), int(&teams[1]["score"])) } else { String::new() },
    }
}

/// Moment count per player
pub fn clip_count(clips: &[Clip]) -> BTreeMap<String, u32> {
    let mut m = BTreeMap::new();
    for c in clips {
        *m.entry(c.steamid.clone()).or_insert(0) += 1;
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Check against reference clips on a real demo: CF_TEST_RAW is parse.cjs output, CF_TEST_JS the expected clips
    #[test]
    fn matches_js() {
        let (Ok(raw), Ok(js)) = (std::env::var("CF_TEST_RAW"), std::env::var("CF_TEST_JS")) else { return };
        let raw: Value = serde_json::from_slice(&std::fs::read(raw).unwrap()).unwrap();
        let js: Value = serde_json::from_slice(&std::fs::read(js).unwrap()).unwrap();
        let p = from_raw("t.dem", &raw, 1.5, 2.0);
        let jc = js["clips"].as_array().unwrap();
        assert_eq!(p.clips.len(), jc.len(), "clip count");
        for (c, j) in p.clips.iter().zip(jc) {
            let tags: Vec<String> = j["tags"].as_array().unwrap().iter().map(|t| norm_tag(t.as_str().unwrap())).collect();
            assert_eq!((c.round, c.steamid.as_str(), c.score as i64, c.kind.as_str(), c.start, c.end), (int(&j["round"]) as u32, j["steamid"].as_str().unwrap(), int(&j["score"]), j["kind"].as_str().unwrap(), int(&j["start"]), int(&j["end"])));
            assert_eq!(c.tags, tags, "tags of round {}", c.round);
            assert_eq!(c.ends_round, truthy(&j["endsRound"]));
            assert_eq!(c.respawn, j["respawn"].as_i64());
            assert_eq!(c.clutch as i64, int(&j["clutch"]));
        }
        assert_eq!(p.max_round as i64, int(&js["maxRound"]));
        assert_eq!(p.hurts.len(), js["hurts"].as_array().unwrap().len());
        let jp: Vec<&str> = js["players"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(p.players.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), jp);
    }
}
