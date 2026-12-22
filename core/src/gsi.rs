// Live game data through Game State Integration, Valve's official mechanism used by streamer overlays
// (VAC doesn't care about it). CS2 posts JSON about the match here: map, round, score, the player's
// kills and headshots per round, weapon. From that we keep match and session history, playtime per
// day and bookmark highlights (3K, 4K, ace, all headshots, knife).
// After a match there's a highlights notification, after the game closes a session summary.
// The game config (gamestate_integration_clipforge.cfg) is written by install; CS2 reads it on launch.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};
use std::sync::OnceLock;
use crate::util::{now_ms, process_running};

const PORT: u16 = 31982;
const TOKEN: &str = "clipforge-gsi";

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct RoundRec {
    pub round: u32,
    pub kills: u32,
    pub hs: u32,
    #[serde(default)]
    pub knife: bool,
    #[serde(default)]
    pub marked: bool,
    // highlight: "ACE", "4K", "3K", "all headshots", "knife", "bookmark"
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct MatchRec {
    pub id: String,
    pub map: String,
    pub mode: String,
    pub started: u64, // unix ms
    #[serde(default)]
    pub ended: Option<u64>,
    #[serde(default)]
    pub finished: bool,
    pub kills: u32,
    pub deaths: u32,
    pub assists: u32,
    pub mvps: u32,
    pub hs: u32,
    #[serde(default)]
    pub team: String,
    #[serde(default)]
    pub score_ct: u32,
    #[serde(default)]
    pub score_t: u32,
    // "win" / "loss" / "draw" / "" (left early)
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub rounds: Vec<RoundRec>,
    #[serde(default)]
    pub weapons: BTreeMap<String, u32>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct SessionRec {
    pub started: u64,
    pub ended: u64,
    pub matches: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct History {
    pub matches: Vec<MatchRec>,
    pub sessions: Vec<SessionRec>,
    // seconds in game per day ("2026-11-03")
    pub days: BTreeMap<String, u64>,
}

// Current match and session state between game messages
#[derive(Default)]
struct Live {
    me: String,
    cur: Option<MatchRec>,
    round_no: u32,
    rk: u32,  // kills this round (max of round_kills)
    rhs: u32, // headshots this round
    prev_rhs: u32, // round_killhs from the previous message: match headshots are counted by increments
    rknife: bool,
    last_kills: u32,
    weapon: String,
    prev_weapon: String, // weapon in the previous message: a knife kill only counts if it was out before the kill too
    session: Option<SessionRec>,
    // where the current match is (ServerInfo.kind) and the community server name, remembered during the match:
    // by the time we're back in the menu the connect line in the log is already reset
    src: String,
    src_name: String,
    last_seen: u64,
    live: Value, // last message, for "in game now" on Home
}

static HISTORY: Mutex<Option<History>> = Mutex::new(None);
static LIVE: Mutex<Option<Live>> = Mutex::new(None);

fn data_file() -> PathBuf {
    crate::util::data_dir().join("history.json")
}

fn with_history<R>(f: impl FnOnce(&mut History) -> R) -> R {
    let mut g = HISTORY.lock().unwrap();
    if g.is_none() {
        let mut h: History = fs::read_to_string(data_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        // roundless matches from older versions: a "draw" and "3K" for the whole match were bugs
        for m in h.matches.iter_mut().filter(|m| roundless(&m.mode)) {
            m.result.clear();
            m.rounds.clear();
        }
        // workshop maps used to end up in stats in older versions
        h.matches.retain(|m| !workshop_map(&m.map));
        *g = Some(h);
    }
    f(g.as_mut().unwrap())
}

fn save_history() {
    let json = with_history(|h| serde_json::to_string(h).unwrap_or_default());
    let p = data_file();
    if let Some(d) = p.parent() { let _ = fs::create_dir_all(d); }
    // write to a temp file first so a crash can't corrupt the old history
    let tmp = p.with_extension("json.tmp");
    if fs::write(&tmp, json).is_ok() { let _ = fs::rename(&tmp, &p); }
}

// local day ("2026-11-03")
fn local_day(ms: u64) -> String {
    crate::util::Local::at(ms).day_key()
}

fn round_tags(r: &RoundRec) -> Vec<String> {
    let mut t = Vec::new();
    match r.kills { k if k >= 5 => t.push("ACE".into()), 4 => t.push("4K".into()), 3 => t.push("3K".into()), _ => {} }
    if r.kills >= 2 && r.hs == r.kills { t.push("all headshots".into()); }
    if r.knife { t.push("knife".into()); }
    if r.marked { t.push("bookmark".into()); }
    t
}

    // round over: rounds with kills go into the match
    // roundless modes: the whole match is one "round" and its kills are the match kills
fn roundless(mode: &str) -> bool {
    matches!(mode, "deathmatch" | "gungameprogressive" | "gungametrbomb" | "armsrace")
}

fn close_round(l: &mut Live) {
    let Some(m) = l.cur.as_mut() else { return };
    let flat = roundless(&m.mode);
        // no rounds, no highlights (3K over a whole DM match isn't a highlight)
    let keep = !flat && l.rk > 0;
    if l.round_no > 0 && keep && !m.rounds.iter().any(|r| r.round == l.round_no) {
        let mut r = RoundRec { round: l.round_no, kills: l.rk, hs: l.rhs, knife: l.rknife, marked: false, tags: vec![] };
        r.tags = round_tags(&r);
        m.rounds.push(r);
    }
    l.rk = 0; l.rhs = 0; l.rknife = false;
}

// Workshop map: GSI calls it "workshop/<id>/<name>"
fn workshop_map(map: &str) -> bool { map.contains('/') || map.starts_with("workshop") }

// Whether a match counts for stats: only official Valve servers and FACEIT. Community servers (DM, aim,
// retake…), bots, workshop maps, demo playback and rendering (CS2 under HLAE) don't.
// Without -condebug the server is unknown, so then only workshop and rendering are filtered out.
fn counts(l: &Live, m: &MatchRec) -> bool {
    if workshop_map(&m.map) { return false; }
    if process_running("HLAE.exe") { return false; }
    match l.src.as_str() {
        "demo" | "local" => false,
        "community" => l.src_name.to_lowercase().contains("faceit")
            || process_running("faceitclient.exe")
            || process_running("FACEIT.exe"),
        _ => true,
    }
}

fn finish_match(l: &mut Live, finished: bool) {
    close_round(l);
    let Some(mut m) = l.cur.take() else { return };
    if !counts(l, &m) { return; }
    m.ended = Some(now_ms());
    m.finished = finished;
    if finished && !roundless(&m.mode) {
        let (mine, theirs) = if m.team == "CT" { (m.score_ct, m.score_t) } else { (m.score_t, m.score_ct) };
        m.result = if mine > theirs { "win" } else if mine < theirs { "loss" } else { "draw" }.into();
    }
    // an empty match (joined and left right away) isn't saved
    if m.kills == 0 && m.deaths == 0 && m.rounds.is_empty() { return; }
    if let Some(s) = l.session.as_mut() { s.matches.push(m.id.clone()); }
    with_history(|h| {
        h.matches.retain(|x| x.id != m.id);
        h.matches.push(m.clone());
        // keep about half a year of history so the file doesn't grow forever
        let cut = now_ms().saturating_sub(183 * 86_400_000);
        h.matches.retain(|x| x.started >= cut);
    });
    save_history();
    emit(Event::MatchEnd(m.clone()));
    let hl: Vec<String> = m.rounds.iter().filter(|r| !r.tags.is_empty()).map(|r| format!("R{} {}", r.round, crate::i18n::tr_any(&r.tags[0]))).collect();
    if finished && !hl.is_empty() {
        emit(Event::Note(Note {
            tag: t!("FragLight · match highlights").into(),
            title: format!("{} · {}", map_title(&m.map), crate::i18n::plural(hl.len() as u64, "{n} highlight", "{n} highlights")),
            sub: t!("{list} · download the demo in Watch", list = hl.iter().take(4).cloned().collect::<Vec<_>>().join(", ")),
        }));
    }
}

fn map_title(map: &str) -> String {
    let n = map.trim_start_matches("de_").trim_start_matches("cs_");
    let mut c = n.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn end_session(l: &mut Live) {
    if l.cur.is_some() { finish_match(l, false); }
    let Some(mut s) = l.session.take() else { return };
    s.ended = l.last_seen.max(s.started);
    // under five minutes without matches isn't a session (opened the menu and left)
    if s.matches.is_empty() && s.ended - s.started < 300_000 { return; }
    with_history(|h| {
        h.sessions.push(s.clone());
        let cut = now_ms().saturating_sub(183 * 86_400_000);
        h.sessions.retain(|x| x.started >= cut);
    });
    save_history();
    emit(Event::SessionEnd(s.clone()));
    let ms: Vec<MatchRec> = with_history(|h| h.matches.iter().filter(|m| s.matches.contains(&m.id)).cloned().collect());
    if !ms.is_empty() {
        let (k, d, hs) = ms.iter().fold((0, 0, 0), |a, m| (a.0 + m.kills, a.1 + m.deaths, a.2 + m.hs));
        let mins = (s.ended - s.started) / 60_000;
        emit(Event::Note(Note {
            tag: t!("FragLight · session summary").into(),
            title: format!("{} · K/D {:.2}", crate::i18n::plural(ms.len() as u64, "{n} match", "{n} matches"), k as f64 / d.max(1) as f64),
            sub: t!("{h} h {m} min · {k} kills · {hs}% headshots", h = mins / 60, m = mins % 60, k, hs = if k > 0 { hs * 100 / k } else { 0 }),
        }));
    }
}

fn s_u32(v: &Value, path: &[&str]) -> Option<u32> {
    let mut x = v;
    for p in path { x = x.get(p)?; }
    x.as_u64().map(|n| n as u32)
}
fn s_str<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut x = v;
    for p in path { x = x.get(p)?; }
    x.as_str()
}

// -insecure in the launch options: this CS2 is recording clips (HLAE requires it) or only plays demos,
// servers with VAC don't let it in
fn insecure(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|a| a.trim_matches('"').eq_ignore_ascii_case("-insecure"))
}

// The same for the running game. It's asked every few seconds: messages come twice a second
fn recording() -> bool {
    static LAST: Mutex<Option<(u64, bool)>> = Mutex::new(None);
    let mut g = LAST.lock().unwrap();
    let now = now_ms();
    if let Some((at, r)) = *g { if now.saturating_sub(at) < 3_000 { return r; } }
    // the last message can arrive when the game is already gone: then it's what it was before
    let r = crate::util::command_line("cs2.exe").map(|c| insecure(&c)).unwrap_or_else(|| g.is_some_and(|(at, r)| r && now.saturating_sub(at) < 30_000));
    *g = Some((now, r));
    r
}

fn handle(v: Value) {
    if s_str(&v, &["auth", "token"]) != Some(TOKEN) { return; }
    // a render isn't playing: no matches, no hours, no session summary after it
    if recording() { return; }
    let mut g = LIVE.lock().unwrap();
    let l = g.get_or_insert_with(Live::default);
    let now = now_ms();
    // playtime per day: between messages (the game sends one at least every 10 s), at most 30 s at a time
    if l.last_seen > 0 {
        let dt = now.saturating_sub(l.last_seen).min(30_000);
        with_history(|h| *h.days.entry(local_day(now)).or_insert(0) += dt / 1000);
    }
        // a break over 5 minutes starts a new session
    if l.session.is_some() && now.saturating_sub(l.last_seen) > 300_000 { end_session(l); }
    if l.session.is_none() { l.session = Some(SessionRec { started: now, ended: now, matches: vec![] }); }
    l.last_seen = now;
    if let Some(me) = s_str(&v, &["provider", "steamid"]) { l.me = me.to_string(); }

    let map = v.get("map");
    let map_name = map.and_then(|m| m.get("name")).and_then(|x| x.as_str()).unwrap_or("");
    let phase = map.and_then(|m| m.get("phase")).and_then(|x| x.as_str()).unwrap_or("");
    if map_name.is_empty() {
        // in the menu: close an unfinished match
        if l.cur.is_some() { finish_match(l, false); }
    } else {
        let new_match = match &l.cur {
            None => phase != "gameover",
            Some(m) => m.map != map_name || (phase == "warmup" && !m.rounds.is_empty()),
        };
        if new_match {
            if l.cur.is_some() { finish_match(l, false); }
            l.cur = Some(MatchRec {
                id: now.to_string(), map: map_name.into(), mode: s_str(&v, &["map", "mode"]).unwrap_or("").into(),
                started: now, ..Default::default()
            });
            l.round_no = 0; l.rk = 0; l.rhs = 0; l.prev_rhs = 0; l.rknife = false; l.last_kills = 0;
            l.src.clear(); l.src_name.clear();
        }
    }
    if l.cur.is_some() {
        let srv = server_now(l.session.as_ref().map(|s| s.started).unwrap_or(0));
        if !srv.kind.is_empty() { l.src = srv.kind; }
        if !srv.name.is_empty() { l.src_name = srv.name; }
        // map.round is rounds played, so the current round is map.round + 1
        let played = s_u32(&v, &["map", "round"]).unwrap_or(0);
        let round_now = played + 1;
        if l.round_no != 0 && round_now != l.round_no { close_round(l); }
        l.round_no = round_now;
        let me_now = s_str(&v, &["player", "steamid"]) == Some(l.me.as_str());
        let m = l.cur.as_mut().unwrap();
        m.score_ct = s_u32(&v, &["map", "team_ct", "score"]).unwrap_or(m.score_ct);
        m.score_t = s_u32(&v, &["map", "team_t", "score"]).unwrap_or(m.score_t);
    // player data is ours only (after death the game sends whoever you're spectating)
        if me_now && phase != "warmup" {
            if let Some(t) = s_str(&v, &["player", "team"]) { m.team = t.into(); }
            let ms = |k: &str| s_u32(&v, &["player", "match_stats", k]);
            let kills = ms("kills").unwrap_or(m.kills);
            m.deaths = ms("deaths").unwrap_or(m.deaths);
            m.assists = ms("assists").unwrap_or(m.assists);
            m.mvps = ms("mvps").unwrap_or(m.mvps);
            l.prev_weapon = l.weapon.clone();
            if let Some(ws) = v.get("player").and_then(|p| p.get("weapons")).and_then(|w| w.as_object()) {
                if let Some(w) = ws.values().find(|w| w.get("state").and_then(|s| s.as_str()) == Some("active")) {
                    l.weapon = w.get("name").and_then(|n| n.as_str()).unwrap_or("").trim_start_matches("weapon_").to_string();
                }
            }
            if kills > l.last_kills {
                let d = kills - l.last_kills;
                let knife = |w: &str| w.contains("knife") || w.contains("bayonet");
        // right after a kill people often pull out the knife: then the gun from the previous message
        // got the kill, and a knife kill only counts if it was already out before the kill
                let gun = if knife(&l.weapon) && !l.prev_weapon.is_empty() && !knife(&l.prev_weapon) { &l.prev_weapon } else { &l.weapon };
                *m.weapons.entry(if gun.is_empty() { "?".into() } else { gun.clone() }).or_insert(0) += d;
                if knife(&l.weapon) && knife(&l.prev_weapon) { l.rknife = true; }
            }
            l.last_kills = kills;
            m.kills = kills;
            l.rk = l.rk.max(s_u32(&v, &["player", "state", "round_kills"]).unwrap_or(0));
        // match headshots via round_killhs increments (in DM it resets every life, in rounds every round)
            let rhs_now = s_u32(&v, &["player", "state", "round_killhs"]).unwrap_or(0);
            if rhs_now > l.prev_rhs { m.hs += rhs_now - l.prev_rhs; }
            l.prev_rhs = rhs_now;
            l.rhs = l.rhs.max(rhs_now);
        }
        if phase == "gameover" { finish_match(l, true); }
    }
    l.live = v;
    emit(Event::Update(live_view(l)));
}

// ---- Where you're playing: the server from the CS2 console log (written with the -condebug launch option) ----
// The line "CCreateGameClientJob creating client connection to '<where>'": IP:port is a community server,
// "=[A:1:…]" an official Valve server (through Steam), loopback your own game with bots, a .dem path a demo.
// For community servers the name and players come from the server itself (A2S_INFO, the same query
// the in-game server browser uses).
#[derive(Serialize, Clone, Default, Debug)]
pub struct ServerInfo {
    // "official" | "community" | "local" | "demo" | "" (unknown)
    pub kind: String,
    pub addr: String,
    pub name: String,
    pub players: u32,
    pub max: u32,
    // false: the CS2 console isn't logged to a file (no -condebug in launch options)
    pub log: bool,
}

static CS2_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static SERVER: Mutex<Option<(ServerInfo, u64)>> = Mutex::new(None); // info and when we asked

fn console_target(session_started: u64) -> (String, bool) {
    let Some(dir) = CS2_DIR.lock().unwrap().clone() else { return (String::new(), false) };
    let p = dir.join("console.log");
    let Ok(meta) = fs::metadata(&p) else { return (String::new(), false) };
    // a log from the previous game launch (or a render) doesn't count
    let fresh = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
    if session_started > 0 && fresh + 60_000 < session_started { return (String::new(), false); }
    // log unchanged since last time: same answer (the game sends messages twice a second)
    static LAST: Mutex<Option<(u64, u64, String)>> = Mutex::new(None);
    if let Some((l, t, target)) = LAST.lock().unwrap().as_ref() {
        if *l == meta.len() && *t == fresh { return (target.clone(), true); }
    }
    let Ok(mut f) = fs::File::open(&p) else { return (String::new(), false) };
    use std::io::Seek;
    let len = meta.len();
    let _ = f.seek(std::io::SeekFrom::Start(len.saturating_sub(512 * 1024)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let mut target = String::new();
    for l in text.lines() {
        if let Some(i) = l.find("creating client connection to '") {
            let rest = &l[i + "creating client connection to '".len()..];
            target = rest.split('\'').next().unwrap_or("").to_string();
        } else if l.contains("Disconnecting from server") {
            target.clear();
        }
    }
    *LAST.lock().unwrap() = Some((len, fresh, target.clone()));
    (target, true)
}

// A2S_INFO: server name, map, players. Answers in ~50 ms; a challenge reply means retry with it
fn a2s_info(addr: &str) -> Option<(String, u32, u32)> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(1200))).ok()?;
    let mut q = b"\xFF\xFF\xFF\xFFTSource Engine Query\0".to_vec();
    let mut buf = [0u8; 1400];
    for _ in 0..2 {
        sock.send_to(&q, addr).ok()?;
        let n = sock.recv(&mut buf).ok()?;
        let b = &buf[..n];
        if n >= 9 && b[4] == 0x41 {
            q.truncate(25);
            q.extend_from_slice(&b[5..9]);
            continue;
        }
        if n < 6 || b[4] != 0x49 { return None; }
    let mut i = 6; // header and protocol version
        let mut cstr = || {
            let s = i;
            while i < n && b[i] != 0 { i += 1; }
            let out = String::from_utf8_lossy(&b[s..i]).to_string();
            i += 1;
            out
        };
        let name = cstr();
        let _map = cstr();
        let _folder = cstr();
        let _game = cstr();
    let at = i + 2; // game id (2 bytes)
        if at + 3 > n { return Some((name, 0, 0)); }
        let (players, max, bots) = (b[at] as u32, b[at + 1] as u32, b[at + 2] as u32);
        return Some((name, players.saturating_sub(bots), max));
    }
    None
}

fn server_now(session_started: u64) -> ServerInfo {
    let (target, log) = console_target(session_started);
    let kind = if target.is_empty() { "" }
        else if target.ends_with(".dem") { "demo" }
        else if target.starts_with("loopback") { "local" }
        else if target.split(':').next().is_some_and(|h| h.split('.').count() == 4 && h.split('.').all(|x| x.parse::<u8>().is_ok())) { "community" }
    // not an IP but a Steam network address ("=[A:1:…]" and the like): only official Valve servers connect that way
        else { "official" };
    let mut info = ServerInfo { kind: kind.into(), addr: if kind == "community" { target.clone() } else { String::new() }, log, ..Default::default() };
    if kind == "community" {
        let mut cache = SERVER.lock().unwrap();
        let stale = !cache.as_ref().is_some_and(|(s, at)| s.addr == target && now_ms().saturating_sub(*at) < 30_000);
        if let Some((s, _)) = cache.as_ref().filter(|(s, _)| s.addr == target) {
            info.name = s.name.clone(); info.players = s.players; info.max = s.max;
        }
        if stale {
    // remember right away that we asked, and ask in the background: the game message doesn't wait for the network
            let keep = cache.as_ref().filter(|(s, _)| s.addr == target).map(|(s, _)| s.clone()).unwrap_or_else(|| info.clone());
            *cache = Some((keep, now_ms()));
            let t = target.clone();
            thread::spawn(move || {
                if let Some((name, players, max)) = a2s_info(&t) {
                    let mut c = SERVER.lock().unwrap();
                    *c = Some((ServerInfo { kind: "community".into(), addr: t, name, players, max, log: true }, now_ms()));
                }
            });
        }
    }
    info
}

// What's going on in the game, for Home and the live line
#[derive(Serialize, Clone, Default, Debug)]
pub struct LiveView {
    pub connected: bool,
    pub map: String,
    pub phase: String,
    pub round: u32,
    pub score_ct: u32,
    pub score_t: u32,
    pub team: String,
    pub kills: u32,
    pub deaths: u32,
    pub hs: u32,
    pub round_kills: u32,
    pub highlights: Vec<RoundRec>,
    pub session_started: Option<u64>,
    // game mode: competitive, premier, deathmatch, casual, scrimcomp2v2…
    pub mode: String,
    // start of the current match (ms): tells one match from the next on the same map
    pub match_started: Option<u64>,
    // "menu": in the main menu, "playing": in a match
    pub activity: String,
    pub server: ServerInfo,
}

fn live_view(l: &Live) -> LiveView {
    let connected = now_ms().saturating_sub(l.last_seen) < 40_000 && l.last_seen > 0;
    let m = l.cur.as_ref();
    LiveView {
        connected,
        map: m.map(|m| m.map.clone()).unwrap_or_default(),
        phase: s_str(&l.live, &["map", "phase"]).unwrap_or("").into(),
        round: l.round_no,
        score_ct: m.map(|m| m.score_ct).unwrap_or(0),
        score_t: m.map(|m| m.score_t).unwrap_or(0),
        team: m.map(|m| m.team.clone()).unwrap_or_default(),
        kills: m.map(|m| m.kills).unwrap_or(0),
        deaths: m.map(|m| m.deaths).unwrap_or(0),
        hs: m.map(|m| m.hs).unwrap_or(0),
        round_kills: l.rk,
        highlights: m.map(|m| m.rounds.iter().filter(|r| !r.tags.is_empty()).cloned().collect()).unwrap_or_default(),
        session_started: l.session.as_ref().map(|s| s.started),
        mode: s_str(&l.live, &["map", "mode"]).unwrap_or("").into(),
        match_started: m.map(|m| m.started),
        activity: s_str(&l.live, &["player", "activity"]).unwrap_or("").into(),
        server: if connected { server_now(l.session.as_ref().map(|s| s.started).unwrap_or(0)) } else { ServerInfo::default() },
    }
}

fn serve(mut s: TcpStream) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut need: Option<usize> = None;
    loop {
        let Ok(n) = s.read(&mut chunk) else { break };
        if n == 0 { break; }
        buf.extend_from_slice(&chunk[..n]);
        if need.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                let len = head.lines().find_map(|l| l.strip_prefix("content-length:").map(|x| x.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                need = Some(pos + 4 + len);
            }
        }
        if need.is_some_and(|n| buf.len() >= n) { break; }
        if buf.len() > 4 << 20 { break; }
    }
    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        if let Ok(v) = serde_json::from_slice::<Value>(&buf[pos + 4..]) { handle(v); }
    }
}

// ---- Events for the app ----

    // Notification: match highlights, session summary
#[derive(Serialize, Clone, Debug)]
pub struct Note {
    pub tag: String,
    pub title: String,
    pub sub: String,
}

#[derive(Clone, Debug)]
pub enum Event {
    Update(LiveView),
    MatchEnd(MatchRec),
    SessionEnd(SessionRec),
    Note(Note),
}

static SINK: OnceLock<Box<dyn Fn(Event) + Send + Sync>> = OnceLock::new();

fn emit(e: Event) {
    if let Some(f) = SINK.get() { f(e); }
}

// Called on app start: receives game messages and watches for the session end.
// Events go to sink (from background threads). An error means the port is taken (e.g. another clipforge is open)
pub fn start(sink: impl Fn(Event) + Send + Sync + 'static) -> Result<(), String> {
    // CLIPFORGE_GSI_PORT is another port for tests (the game config still points at PORT)
    let port = std::env::var("CLIPFORGE_GSI_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(PORT);
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| t!("port {port} is taken: another program is receiving game data (another FragLight open?): {e}", port, e))?;
    if SINK.set(Box::new(sink)).is_err() { return Err(t!("game data receiver is already running").into()); }
    thread::spawn(move || {
        for s in listener.incoming().flatten() {
            thread::spawn(move || serve(s));
        }
    });
            // the game went quiet: closed means the session ended right away; open but silent for 40+ s means "no connection".
            // The game sends no last message on close, so the screen gets updated from here
    thread::spawn(move || {
        let mut was_connected = false;
        loop {
            thread::sleep(Duration::from_secs(5));
            let (idle, session) = {
                let g = LIVE.lock().unwrap();
                g.as_ref().map(|l| (now_ms().saturating_sub(l.last_seen), l.session.is_some())).unwrap_or((u64::MAX, false))
            };
            let connected = idle < 40_000;
            let closed = idle > 12_000 && session && !process_running("cs2.exe");
            if closed || (was_connected && !connected) {
                let mut g = LIVE.lock().unwrap();
                if let Some(l) = g.as_mut() {
                    if closed {
                        end_session(l);
            // no game means no connection, even if the last message was recent
                        l.last_seen = now_ms().saturating_sub(60_000);
                        l.live = Value::Null;
                    }
                    emit(Event::Update(live_view(l)));
                }
            }
            was_connected = connected && !closed;
        }
    });
    Ok(())
}

// Game config: game\csgo\cfg\gamestate_integration_clipforge.cfg. true if it was (re)written
// (if CS2 is already running, data starts flowing after it restarts)
pub fn install(cs2: &str) -> Result<bool, String> {
    let exe = Path::new(cs2);
    let game = exe.ancestors().nth(3).ok_or(t!("invalid cs2.exe path"))?;
    // the console log (console.log) is there too, it tells which server you're on
    *CS2_DIR.lock().unwrap() = Some(game.join("csgo"));
    let dir = game.join("csgo").join("cfg");
    if !dir.exists() { return Err(t!("no folder {dir}", dir = dir.display())); }
    let body = format!(
        "\"clipforge\"\n{{\n  \"uri\" \"http://127.0.0.1:{PORT}\"\n  \"timeout\" \"5.0\"\n  \"buffer\" \"0.1\"\n  \"throttle\" \"0.5\"\n  \"heartbeat\" \"10.0\"\n  \"auth\" {{ \"token\" \"{TOKEN}\" }}\n  \"data\"\n  {{\n    \"provider\" \"1\"\n    \"map\" \"1\"\n    \"round\" \"1\"\n    \"player_id\" \"1\"\n    \"player_state\" \"1\"\n    \"player_match_stats\" \"1\"\n    \"player_weapons\" \"1\"\n  }}\n}}\n"
    );
    let path = dir.join("gamestate_integration_clipforge.cfg");
    if fs::read_to_string(&path).ok().as_deref() == Some(body.as_str()) { return Ok(false); }
    fs::write(&path, body).map_err(|e| e.to_string())?;
    Ok(true)
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct HomeData {
    pub history: History,
    pub live: LiveView,
}

pub fn home() -> HomeData {
    let history = with_history(|h| h.clone());
    let g = LIVE.lock().unwrap();
    let live = g.as_ref().map(live_view).unwrap_or_else(|| live_view(&Live::default()));
    HomeData { history, live }
}

// Modes without rounds and team score (deathmatch, arms race), for the screen
pub fn is_roundless(mode: &str) -> bool { roundless(mode) }

#[cfg(test)]
mod tests {
    use super::insecure;

    #[test]
    fn a_render_is_told_from_a_game() {
        assert!(insecure(r#""C:\Steam\game\bin\win64\cs2.exe" -steam -insecure -novid +playdemo "C:/my clips/skins.dem" +exec clipforge"#));
        assert!(!insecure(r#""C:\Steam\game\bin\win64\cs2.exe" -steam -condebug -novid"#));
        assert!(!insecure(r#""C:\not-insecure\cs2.exe" -steam"#));
    }

    #[cfg(windows)]
    #[test]
    fn own_command_line_is_read() {
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_string_lossy().into_owned();
        assert!(crate::util::command_line(&name).unwrap().contains(name.trim_end_matches(".exe")));
        assert!(crate::util::command_line("no such program.exe").is_none());
    }
}
