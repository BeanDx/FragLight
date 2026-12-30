// Players of the current match (MM, Premier) for FACEIT levels on Home. GSI only gives the full player
// list to spectators, so steamids and nicks are read from client.dll memory (player controllers in
// the entity list). Experimental and off by default: VAC could treat reading game memory as a cheat.
// Access is minimal: PROCESS_VM_READ only, the handle lives for one poll, nothing is ever written.
// Nothing is read while the FACEIT anti-cheat is running.
// Offsets are found in client.dll on the disk (client_dll.rs), so they fit right after an update of CS2. The public
// a2x/cs2-dumper dump, cached on disk, is the fallback.
use serde::Serialize;
use serde_json::Value;
use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use crate::util::now_ms;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW, MODULEENTRY32W,
    PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_VM_READ};

const DUMPER: &str = "https://raw.githubusercontent.com/a2x/cs2-dumper/main/output";
const REFRESH_MS: u64 = 6 * 3600 * 1000; // pull a fresh dump every 6 hours
/// CS2 has been updated and the offsets haven't: nothing is read until they are
pub const OUTDATED: &str = "The player list will be back once the data for the new CS2 version is out";

#[derive(Clone, Copy)]
struct Offsets {
    entity_list: u64,
    steam_id: u64,
    name: u64,
    team: u64,
    extra: Option<Extra>, // missing from the dump: only steamid, nick and team
    // all controller fields we need sit in one chunk of memory, read in a single call
    block: u64, // chunk start (offset from the controller)
    block_len: usize,
    game: u32, // CS2 version the dump was made for: 14201 is 1.42.0.1
}

/// "1.42.0.2" → 14202, the way the dump writes it
fn version_number(patch: &str) -> Option<u32> {
    patch.chars().filter(|c| *c != '.').collect::<String>().parse().ok()
}

// CCSPlayerController fields that the scoreboard shows anyway (rating, wins, prediction, ping).
// They're not read separately: they land in the same chunk as steamid, nick and team.
#[derive(Clone, Copy)]
struct Extra {
    ping: u64,
    rank: u64,
    wins: u64,
    rank_type: u64,
    win: u64,
    loss: u64,
    tie: u64,
}
const BLOCK_MAX: u64 = 0x1000; // a chunk over 4 KB means a weird dump, skip the extra fields

#[derive(Serialize, Clone, Default, Debug)]
pub struct Live {
    pub ping: u32,
    pub rank: i32,      // Premier: rating, MM: map rank (1–18), 0: none
    pub rank_type: u8,  // 11 Premier, 12 MM, 7 and 10 are Wingman modes
    pub wins: i32,
    pub win: i32,       // rating prediction from the game: after a win / loss / tie
    pub loss: i32,
    pub tie: i32,
}

// bounds of the memory chunk the fields land in (offset, size)
fn span(fields: &[(u64, u64)]) -> (u64, u64) {
    let a = fields.iter().map(|f| f.0).min().unwrap_or(0);
    let b = fields.iter().map(|f| f.0 + f.1).max().unwrap_or(0);
    (a, b - a)
}

#[derive(Serialize, Clone, Debug)]
pub struct LobbyPlayer {
    pub steamid: String,
    pub name: String,
    pub team: String, // "T" | "CT" | ""
    pub live: Option<Live>,
}

static OFFS: Mutex<Option<(u64, Offsets)>> = Mutex::new(None); // (load time, offsets)

fn cache_dir() -> PathBuf {
    crate::util::data_dir().join("offsets")
}

/// Drop the cached offsets so the next lobby read downloads the dump for the current game build
pub fn forget_offsets() {
    *OFFS.lock().unwrap() = None;
    let dir = cache_dir();
    let _ = fs::remove_file(dir.join("offsets.json"));
    let _ = fs::remove_file(dir.join("client_dll.json"));
    let _ = fs::remove_file(dir.join("info.json"));
}

fn parse(offsets: &str, client: &str, info: &str) -> Option<Offsets> {
    let game = serde_json::from_str::<Value>(info).ok()?["build_number"].as_u64()? as u32;
    let o: Value = serde_json::from_str(offsets).ok()?;
    let c: Value = serde_json::from_str(client).ok()?;
    let cls = &c["client.dll"]["classes"];
    let f = &cls["CCSPlayerController"]["fields"];
    let list = o["client.dll"]["dwEntityList"].as_u64()?;
    let base = |n: &str| match n {
        "m_steamID" | "m_iszPlayerName" => cls["CBasePlayerController"]["fields"][n].as_u64(),
        "m_iTeamNum" => cls["C_BaseEntity"]["fields"][n].as_u64(),
        _ => f[n].as_u64(),
    };
    layout(base, list, game)
}

const FIELDS: [&str; 10] = [
    "m_steamID", "m_iszPlayerName", "m_iTeamNum", "m_iPing", "m_iCompetitiveRanking", "m_iCompetitiveWins", "m_iCompetitiveRankType",
    "m_iCompetitiveRankingPredicted_Win", "m_iCompetitiveRankingPredicted_Loss", "m_iCompetitiveRankingPredicted_Tie",
];

/// Offsets from the installed game's own client.dll. Searched once per file; None: this build looks different
fn own(cs2: &str, game: Option<u32>) -> Option<Offsets> {
    type Seen = (PathBuf, u64, std::time::SystemTime);
    static OWN: Mutex<Option<(Seen, Option<Offsets>)>> = Mutex::new(None);
    let dll = crate::s2v::csgo_dir(cs2)?.join("bin").join("win64").join("client.dll");
    let meta = fs::metadata(&dll).ok()?;
    let seen = (dll, meta.len(), meta.modified().ok()?);
    let mut own = OWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((s, o)) = &*own && *s == seen { return *o; }
    let file = fs::read(&seen.0).ok()?;
    let o = crate::client_dll::Dll::new(&file).and_then(|d| {
        let f = d.fields(&FIELDS);
        layout(|n| f.get(n).copied(), d.entity_list()?, game.unwrap_or(0))
    });
    if o.is_none() { log::warn!("lobby: offsets not found in client.dll"); }
    *own = Some((seen, o));
    o
}

/// Puts the fields together, `g` gives the offset of a field by its name
fn layout(g: impl Fn(&str) -> Option<u64>, entity_list: u64, game: u32) -> Option<Offsets> {
    let extra = (|| Some(Extra {
        ping: g("m_iPing")?, rank: g("m_iCompetitiveRanking")?, wins: g("m_iCompetitiveWins")?,
        rank_type: g("m_iCompetitiveRankType")?, win: g("m_iCompetitiveRankingPredicted_Win")?,
        loss: g("m_iCompetitiveRankingPredicted_Loss")?, tie: g("m_iCompetitiveRankingPredicted_Tie")?,
    }))();
    let (steam_id, name, team) = (g("m_steamID")?, g("m_iszPlayerName")?, g("m_iTeamNum")?);
    let base = [(steam_id, 8), (name, 128), (team, 1)];
    let (bs, bl) = span(&base);
    if bl > BLOCK_MAX { return None; }
    let mut all = base.to_vec();
    if let Some(e) = extra {
        all.extend([(e.ping, 4), (e.rank, 4), (e.wins, 4), (e.rank_type, 1), (e.win, 4), (e.loss, 4), (e.tie, 4)]);
    }
    let (es, el) = span(&all);
    let (extra, block, block_len) = if el <= BLOCK_MAX { (extra, es, el) } else { (None, bs, bl) };
    Some(Offsets { entity_list, steam_id, name, team, extra, block, block_len: block_len as usize, game })
}

fn fetch(file: &str) -> Result<String, String> {
    let mut r = ureq::get(&format!("{DUMPER}/{file}")).call().map_err(|e| t!("couldn't download offsets: {e}", e))?;
    r.body_mut().read_to_string().map_err(|e| e.to_string())
}

// offsets from memory, the disk cache or fresh from GitHub (force: the dump is known not to fit)
fn offsets(force: bool) -> Result<Offsets, String> {
    let now = now_ms();
    if let Some((at, o)) = *OFFS.lock().unwrap() {
        // a fresh GitHub dump at most every 10 minutes, even if this one doesn't fit
        if now - at < if force { 10 * 60_000 } else { REFRESH_MS } { return Ok(o); }
    }
    let dir = cache_dir();
    let (po, pc, pi) = (dir.join("offsets.json"), dir.join("client_dll.json"), dir.join("info.json"));
    let cached = || parse(&fs::read_to_string(&po).ok()?, &fs::read_to_string(&pc).ok()?, &fs::read_to_string(&pi).ok()?);
    let cached_age = fs::metadata(&po).and_then(|m| m.modified()).ok()
        .and_then(|t| t.elapsed().ok()).map(|d| d.as_millis() as u64);
    if !force && cached_age.is_some_and(|a| a < REFRESH_MS) {
        if let Some(o) = cached() { *OFFS.lock().unwrap() = Some((now, o)); return Ok(o); }
    }
    match (|| Ok((fetch("offsets.json")?, fetch("client_dll.json")?, fetch("info.json")?)))() {
        Ok((a, b, i)) => {
            let o = parse(&a, &b, &i).ok_or(t!("the cs2-dumper dump is missing required fields"))?;
            let _ = fs::create_dir_all(&dir);
            let _ = fs::write(&po, &a);
            let _ = fs::write(&pc, &b);
            let _ = fs::write(&pi, &i);
            *OFFS.lock().unwrap() = Some((now, o));
            Ok(o)
        }
        Err(e) => {
            // offline: work with the old cache if there is one
            let o = cached().ok_or::<String>(e)?;
            *OFFS.lock().unwrap() = Some((now, o));
            Ok(o)
        }
    }
}

fn wide(s: &[u16]) -> String {
    let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n])
}

fn find_cs2() -> (Option<u32>, bool) {
    let (mut pid, mut faceit) = (None, false);
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE { return (None, false); }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let name = wide(&e.szExeFile).to_lowercase();
            if name == "cs2.exe" { pid = Some(e.th32ProcessID); }
            if name == "faceit.exe" || name == "faceitclient.exe" || name == "faceitservice.exe" { faceit = true; }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    (pid, faceit)
}

fn client_base(pid: u32) -> Option<u64> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snap == INVALID_HANDLE_VALUE { return None; }
        let mut m: MODULEENTRY32W = std::mem::zeroed();
        m.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut ok = Module32FirstW(snap, &mut m) != 0;
        let mut base = None;
        while ok {
            if wide(&m.szModule).eq_ignore_ascii_case("client.dll") { base = Some(m.modBaseAddr as u64); break; }
            ok = Module32NextW(snap, &mut m) != 0;
        }
        CloseHandle(snap);
        base
    }
}

struct Proc(*mut c_void);
impl Drop for Proc {
    fn drop(&mut self) { unsafe { CloseHandle(self.0); } }
}
impl Proc {
    fn bytes(&self, addr: u64, buf: &mut [u8]) -> bool {
        if addr < 0x10000 { return false; }
        let mut got = 0usize;
        let ok = unsafe { ReadProcessMemory(self.0, addr as *const c_void, buf.as_mut_ptr() as *mut c_void, buf.len(), &mut got) };
        ok != 0 && got == buf.len()
    }
    fn u64(&self, addr: u64) -> Option<u64> {
        let mut b = [0u8; 8];
        self.bytes(addr, &mut b).then(|| u64::from_le_bytes(b))
    }
}

        // real SteamID64 (bots have 0)
fn real_id(id: u64) -> bool { (76561197960265729..76561202255233023).contains(&id) }

// Player controllers live in the first 64 slots of the entity list. The CEntityIdentity size
// changed between patches (0x78 → 0x70), so try both; the first that fits wins.
// Reads per poll: the list, one slot block per entry size (all 64 slots in it) and 2 per slot:
// the controller pointer and one chunk with all player fields.
fn scan(p: &Proc, client: u64, o: Offsets) -> Vec<LobbyPlayer> {
    let Some(list) = p.u64(client + o.entity_list) else { return vec![] };
    let Some(chunk) = p.u64(list + 16) else { return vec![] }; // slots 0–511 are in the first block
    let mut buf = vec![0u8; o.block_len];
    let at = |off: u64| (off - o.block) as usize;
    for stride in [0x70u64, 0x78] {
        let mut out: Vec<LobbyPlayer> = vec![];
        for i in 1u64..=64 {
            let Some(ctrl) = p.u64(chunk + stride * i) else { continue };
            if !p.bytes(ctrl + o.block, &mut buf) { continue; }
            let b = &buf;
            let u64_ = |off: u64| u64::from_le_bytes(b[at(off)..at(off) + 8].try_into().unwrap());
            let i32_ = |off: u64| i32::from_le_bytes(b[at(off)..at(off) + 4].try_into().unwrap());
            let id = u64_(o.steam_id);
            if !real_id(id) || out.iter().any(|x| x.steamid == id.to_string()) { continue; }
            let nb = &b[at(o.name)..at(o.name) + 128];
            let n = nb.iter().position(|&c| c == 0).unwrap_or(nb.len());
            let name = String::from_utf8_lossy(&nb[..n]).into_owned();
            let team = match b[at(o.team)] { 2 => "T", 3 => "CT", _ => "" };
            let live = o.extra.map(|e| Live {
                ping: i32_(e.ping).max(0) as u32,
                rank: i32_(e.rank),
                rank_type: b[at(e.rank_type)],
                wins: i32_(e.wins),
                win: i32_(e.win),
                loss: i32_(e.loss),
                tie: i32_(e.tie),
            });
            out.push(LobbyPlayer { steamid: id.to_string(), name, team: team.into(), live });
        }
        if !out.is_empty() { return out; }
    }
    vec![]
}

/// The running CS2, unless its memory must not be read
fn running() -> Result<u32, String> {
    let (pid, faceit) = find_cs2();
    if faceit { return Err(t!("FACEIT anti-cheat is running: game memory is not read on FACEIT").into()); }
    Ok(pid.ok_or(t!("CS2 is not running"))?)
}

fn read(pid: u32, o: Offsets) -> Result<Vec<LobbyPlayer>, String> {
    let client = client_base(pid).ok_or(t!("CS2 is still loading"))?;
    let h = unsafe { OpenProcess(PROCESS_VM_READ, 0, pid) };
    if h.is_null() { return Err(t!("Windows denied access to the CS2 process").into()); }
    let p = Proc(h);
    Ok(scan(&p, client, o))
}

// game: version of the installed CS2
fn read_once(force: bool, game: Option<u32>) -> Result<Vec<LobbyPlayer>, String> {
    let pid = running()?;
    let mut o = offsets(force)?;
    // offsets of an older version point at random places, so the game's memory isn't touched with them at all
    if game.is_some_and(|g| o.game < g) {
        o = offsets(true)?;
        if game.is_some_and(|g| o.game < g) { return Err(crate::i18n::tr(OUTDATED).into()); }
    }
    read(pid, o)
}

// Players on the server you're on. Empty means not in a match (menu, map loading).
// in_match comes from GSI: if we're surely on a server and found nobody, the dump doesn't fit this game version.
pub fn players(in_match: bool, cs2: &str) -> Result<Vec<LobbyPlayer>, String> {
    let game = crate::gamever::read(cs2).and_then(|b| version_number(&b.patch));
    let pid = running()?;
    if let Some(o) = own(cs2, game) {
        let got = read(pid, o)?;
        if !got.is_empty() || !in_match { return Ok(got); }
    }
    // the game looks different inside now: the public dump, if it is for this version
    let got = read_once(false, game)?;
    if !got.is_empty() || !in_match { return Ok(got); }
        let again = read_once(true, game)?; // fresh dump from GitHub
    if again.is_empty() { Err(crate::i18n::tr(OUTDATED).into()) } else { Ok(again) }
}

// ---- Match player profiles: everything by steamid from third-party services, no memory reads ----
// Leetify (no key): Premier rating, MM map ranks, FACEIT, match count and winrate.
// Steam: avatar (profile.rs cache). FACEIT Data API: exact current level and elo if a key is set.

#[derive(Serialize, Clone, Default, Debug)]
pub struct LobbyProfile {
    pub steamid: String,
    pub avatar: String,
    pub premier: Option<u64>,
    pub comp: Option<u64>, // MM rank on the current map (1–18)
    pub faceit: Option<u64>,
    pub faceit_elo: Option<u64>,
    pub matches: Option<u64>,
    pub winrate: Option<f64>,
    pub vac: bool,
    pub country: String, // FACEIT country code (ru, ua, de…)
    pub faceit_nick: String,
    // Leetify: ratings 0–100 and reaction time
    pub aim: Option<f64>,
    pub utility: Option<f64>,
    pub opening: Option<f64>,
    pub reaction_ms: Option<f64>,
    pub first_match: String, // first match on Leetify (ISO date)
    pub bans: u32,
    // Steam
    pub since: String, // «December 3, 2021»
    pub public: bool,
    pub limited: bool,
    pub friends: Vec<String>, // friends' steamids (for parties); empty: private list or no friends
    pub friends_hidden: bool,
    pub steam_ok: bool, // Steam answered, so age, privacy and bans are known
    // player stats: FACEIT if they have 10+ wins there, otherwise Premier, otherwise MM (from Leetify)
    pub stat: Option<Stat>,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Stat {
    pub source: String, // faceit | premier | mm
    pub kd: Option<f64>,
    pub wr: Option<f64>, // %
    pub matches: u64,    // matches the winrate is based on
    pub hs: Option<f64>, // headshot kill %
    pub adr: Option<f64>,
    pub kd_games: u64, // matches the K/D was computed from (Leetify gives the last few)
    // on the current map
    pub map_wr: Option<f64>,
    pub map_kd: Option<f64>,
    pub map_matches: u64,
}

// FACEIT stats are only used if there are at least a few games there
const FACEIT_MIN_WINS: f64 = 10.0;
// K/D for Premier and MM: Leetify only has it in match details, so take the last 5
const KD_GAMES: usize = 5;

static MATCHES: Mutex<Option<std::collections::HashMap<String, Value>>> = Mutex::new(None);

fn leet_match(id: &str) -> Option<Value> {
    if let Some(v) = MATCHES.lock().unwrap().as_ref().and_then(|c| c.get(id).cloned()) { return Some(v); }
    let url = format!("https://api-public.cs-prod.leetify.com/v2/matches/{id}");
    let mut r = ureq::get(&url).header("User-Agent", "clipforge").call().ok()?;
    let v: Value = serde_json::from_str(&r.body_mut().read_to_string().ok()?).ok()?;
    MATCHES.lock().unwrap().get_or_insert_with(Default::default).insert(id.into(), v.clone());
    Some(v)
}

// Premier (rank_type 11) or other matchmaking from recent Leetify matches
fn leet_stat(leet: &Value, steamid: &str, map: &str) -> Option<Stat> {
    let recent = leet["recent_matches"].as_array()?;
    let mm: Vec<&Value> = recent.iter().filter(|m| m["data_source"].as_str() == Some("matchmaking")).collect();
    let premier: Vec<&Value> = mm.iter().copied().filter(|m| m["rank_type"].as_u64() == Some(11)).collect();
    let (source, list) = if !premier.is_empty() { ("premier", premier) } else if !mm.is_empty() { ("mm", mm) } else { return None };
    let wins = |l: &[&Value]| l.iter().filter(|m| m["outcome"].as_str() == Some("win")).count() as f64;
    let on_map: Vec<&Value> = list.iter().copied().filter(|m| m["map_name"].as_str() == Some(map)).collect();
    let mut st = Stat {
        source: source.into(),
        wr: Some(wins(&list) / list.len() as f64 * 100.0),
        matches: list.len() as u64,
        map_wr: (!on_map.is_empty()).then(|| wins(&on_map) / on_map.len() as f64 * 100.0),
        map_matches: on_map.len() as u64,
        ..Default::default()
    };
    let (mut k, mut d, mut hs, mut dmg, mut rounds, mut games) = (0.0, 0.0, 0.0, 0.0, 0.0, 0u64);
    for m in list.iter().take(KD_GAMES) {
        let Some(id) = m["id"].as_str() else { continue };
        let Some(full) = leet_match(id) else { continue };
        let Some(me) = full["stats"].as_array().and_then(|a| a.iter().find(|x| x["steam64_id"].as_str() == Some(steamid))) else { continue };
        k += num(&me["total_kills"]).unwrap_or(0.0);
        d += num(&me["total_deaths"]).unwrap_or(0.0);
        hs += num(&me["total_hs_kills"]).unwrap_or(0.0);
        dmg += num(&me["total_damage"]).unwrap_or(0.0);
        rounds += num(&me["rounds_count"]).unwrap_or(0.0);
        games += 1;
    }
    if games > 0 {
        st.kd = Some(k / d.max(1.0));
        st.hs = (k > 0.0).then(|| hs / k * 100.0);
        st.adr = (rounds > 0.0).then(|| dmg / rounds);
        st.kd_games = games;
    }
    Some(st)
}

// steamcommunity.com answers 429 quickly, so friends pages are fetched one at a time
static STEAM_GATE: Mutex<()> = Mutex::new(());

fn num(v: &Value) -> Option<f64> { v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())) }

// "Dust2" / "de_dust2" → "de_dust2"
fn map_id(m: &str) -> String {
    let s: String = m.to_lowercase().split_whitespace().collect();
    if s.contains('_') { s } else { format!("de_{s}") }
}

static LEET: Mutex<Option<std::collections::HashMap<String, (u64, Value)>>> = Mutex::new(None);

fn leetify(id: &str) -> Option<Value> {
    let now = now_ms();
    if let Some((at, v)) = LEET.lock().unwrap().as_ref().and_then(|c| c.get(id).cloned()) {
        if now - at < 30 * 60_000 { return Some(v); }
    }
    let url = format!("https://api-public.cs-prod.leetify.com/v3/profile?steam64_id={id}");
    let v: Value = match ureq::get(&url).header("User-Agent", "clipforge").call() {
        Ok(mut r) => serde_json::from_str(&r.body_mut().read_to_string().ok()?).ok()?,
        Err(ureq::Error::StatusCode(404)) => Value::Null, // not on Leetify; remember that so we don't ask again
        Err(_) => return None,
    };
    LEET.lock().unwrap().get_or_insert_with(Default::default).insert(id.into(), (now, v.clone()));
    Some(v)
}

pub fn profile(steamid: &str, map: &str, key: &str) -> Result<LobbyProfile, String> {
    let (steamid, map, key) = (steamid.to_string(), map.to_string(), key.to_string());
    if !steamid.parse::<u64>().is_ok_and(real_id) { return Err(t!("not a SteamID64").into()); }
    let id = steamid.clone();
    let leet = leetify(&id).unwrap_or(Value::Null);
    let r = &leet["ranks"];
    let mut p = LobbyProfile {
        steamid: steamid.clone(),
        premier: r["premier"].as_u64().filter(|&x| x > 0),
        comp: r["competitive"].as_array().and_then(|a| a.iter().find(|m| m["map_name"].as_str() == Some(map.as_str())))
            .and_then(|m| m["rank"].as_u64()).filter(|&x| x > 0),
        faceit: r["faceit"].as_u64().filter(|&x| x > 0),
        faceit_elo: r["faceit_elo"].as_u64().filter(|&x| x > 0),
        matches: leet["total_matches"].as_u64(),
        winrate: leet["winrate"].as_f64(),
        vac: leet["bans"].as_array().is_some_and(|b| !b.is_empty()),
        bans: leet["bans"].as_array().map_or(0, |b| b.len() as u32),
        aim: num(&leet["rating"]["aim"]),
        utility: num(&leet["rating"]["utility"]),
        opening: num(&leet["rating"]["opening"]),
        reaction_ms: num(&leet["stats"]["reaction_time_ms"]).filter(|&x| x > 0.0),
        first_match: leet["first_match_date"].as_str().unwrap_or("").into(),
        ..Default::default()
    };
    if key.trim().len() >= 32 {
        let (id, k) = (steamid.clone(), key.clone());
        let fc = (move || {
            let key = k;
            let url = format!("https://open.faceit.com/data/v4/players?game=cs2&game_player_id={id}");
            let mut r = ureq::get(&url).header("Authorization", &format!("Bearer {}", key.trim())).call().ok()?;
            serde_json::from_str::<Value>(&r.body_mut().read_to_string().ok()?).ok()
        })();
        if let Some(v) = fc {
            let g = &v["games"]["cs2"];
            if let Some(l) = g["skill_level"].as_u64() { p.faceit = Some(l); }
            if let Some(e) = g["faceit_elo"].as_u64() { p.faceit_elo = Some(e); }
            p.country = v["country"].as_str().unwrap_or("").to_lowercase();
            p.faceit_nick = v["nickname"].as_str().unwrap_or("").into();
        // FACEIT avatar as a fallback in case Steam doesn't answer
            p.avatar = v["avatar"].as_str().unwrap_or("").into();
            if let Some(pid) = v["player_id"].as_str().map(String::from) {
                let key = key.clone();
                let all = (move || {
                    let url = format!("https://open.faceit.com/data/v4/players/{pid}/stats/cs2");
                    let mut r = ureq::get(&url).header("Authorization", &format!("Bearer {}", key.trim())).call().ok()?;
                    serde_json::from_str::<Value>(&r.body_mut().read_to_string().ok()?).ok()
                })();
                if let Some(all) = all {
                    let life = &all["lifetime"];
                    if num(&life["Wins"]).unwrap_or(0.0) >= FACEIT_MIN_WINS {
                        let mid = map_id(&map);
                        let seg = all["segments"].as_array().and_then(|a| a.iter()
                            .find(|s| s["mode"].as_str().is_none_or(|m| m == "5v5") && map_id(s["label"].as_str().unwrap_or("")) == mid))
                            .map(|s| s["stats"].clone()).unwrap_or(Value::Null);
                        p.stat = Some(Stat {
                            source: "faceit".into(),
                            kd: num(&life["Average K/D Ratio"]),
                            wr: num(&life["Win Rate %"]),
                            matches: num(&life["Matches"]).unwrap_or(0.0) as u64,
                            hs: num(&life["Average Headshots %"]),
                            adr: num(&life["ADR"]).filter(|&x| x > 0.0),
                            map_wr: num(&seg["Win Rate %"]),
                            map_kd: num(&seg["Average K/D Ratio"]),
                            map_matches: num(&seg["Matches"]).unwrap_or(0.0) as u64,
                            ..Default::default()
                        });
                    }
                }
            }
        }
    }
    // no FACEIT (or under 10 wins there): Premier, and without it MM
    if p.stat.is_none() {
        let (id, m) = (steamid.clone(), map.clone());
        p.stat = leet_stat(&leet, &id, &m);
    }
    // Steam: profile, then friends (for parties). steamcommunity.com cuts off frequent requests,
    // so everything goes one at a time with a pause; once Steam refuses we stop asking for friends
    let id = steamid.clone();
    let steam = Some((move || {
        let _g = STEAM_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let prof = crate::steam_web::profile(&id);
        std::thread::sleep(std::time::Duration::from_millis(700));
        let friends = match &prof {
            Ok(s) if s.public && !s.stale => {
                let f = crate::steam_web::friends(&id);
                std::thread::sleep(std::time::Duration::from_millis(700));
                f.ok()
            }
            _ => None,
        };
        (prof, friends)
    })());
    match steam {
        Some((Ok(s), friends)) => {
            p.steam_ok = true;
            if !s.avatar.is_empty() { p.avatar = s.avatar; }
            p.vac |= s.vac;
            p.since = s.since;
            p.public = s.public;
            p.limited = s.limited;
            match friends {
                Some(l) if !l.is_empty() => p.friends = l.into_iter().map(|f| f.steamid).collect(),
                _ => p.friends_hidden = true,
            }
        }
        _ => p.friends_hidden = true,
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the file of the installed game is read. CLIPFORGE_CS2=<cs2.exe>
    #[test]
    #[ignore]
    fn offsets_of_the_installed_game() {
        let cs2 = std::env::var("CLIPFORGE_CS2").unwrap();
        let t = std::time::Instant::now();
        let o = own(&cs2, None).unwrap();
        println!("list {}, steamid {}, name {}, team {}, block {}+{}, extra {}, {:?}", o.entity_list, o.steam_id, o.name, o.team, o.block, o.block_len, o.extra.is_some(), t.elapsed());
        assert!(o.extra.is_some());
    }

    #[test]
    fn dump_version_is_compared_with_the_game() {
        assert_eq!(version_number("1.42.0.2"), Some(14202));
        assert_eq!(version_number(""), None);
        let client = r#"{"client.dll":{"classes":{"CCSPlayerController":{"fields":{}},"C_BaseEntity":{"fields":{"m_iTeamNum":1003}},
            "CBasePlayerController":{"fields":{"m_steamID":1920,"m_iszPlayerName":1776}}}}}"#;
        let o = parse(r#"{"client.dll":{"dwEntityList":100}}"#, client, r#"{"build_number":14201,"timestamp":"x"}"#).unwrap();
        assert!(o.game < version_number("1.42.0.2").unwrap());
        assert!(parse(r#"{"client.dll":{"dwEntityList":100}}"#, client, "{}").is_none());
    }
}
