// The CS:GO half: bots on a local server replay the moment and HLAE records it.
// Two passes over the same ticks in one game. "picture": the host watches the bot that plays the player, which gives
// the exact camera. "hud": the host is the player himself, so the game draws the real HUD, over black and over white.
// Play::Split keeps the two apart, in clean/ and hudlayer/, for every frame.
// This order matters: a host who has already played keeps a part of his own eye height and recoil as a spectator. So a
// clip of several moments, which are all recorded in one game, first gets all of its pictures and then every HUD.
// Moments on another map get a game of their own, whatever demo they come from.
// Frames are made while the game still records. The two are joined behind it, while the next moment is on.
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use super::{FPS, Play, Shot, VIEWMODEL, install, screen, stopped};

#[path = "csgo_crosshair.rs"]
mod crosshair;
#[path = "csgo_frames.rs"]
mod frames;
#[path = "csgo_game.rs"]
mod game;

use frames::{Pic, Raw, Take};
use game::{Fail, Game};

/// All streams of the HLAE setup. They record unless switched off, and only the files of the used ones get deleted:
/// a forgotten one fills the disk
const STREAMS: [&str; 4] = ["frclean", "frdepth", "frhudb", "frhudw"];

/// Streams that a pass needs
fn recorded(picture: bool, layers: bool) -> &'static [&'static str] {
    match (picture, layers) {
        (true, true) => &["frclean", "frdepth"],
        (true, false) => &["frclean"],
        (false, _) => &["frhudb", "frhudw"],
    }
}

/// Data folder of the plugin, from the game folder. Every moment has its own in it, see Plan::name
const DATA: &str = "addons/sourcemod/data/fragreplay/clip";
const TICK: f64 = 64.0;
/// Raw frames in a 60th of a second where motion blur is wanted: in calm moments, and where the camera turns so fast that
/// the single pictures would show as stripes. They cost most of the time of a recording: about 80 are made in a second.
/// What is missing between them on a turn is filled in, see `frames::blend`
const SUB: usize = 6;
const SUB_FAST: usize = 12;
/// Longest way of the picture between two raw frames on a turn before there are more of them, as a part of its width
const STEP: f64 = 8.0 / 1440.0;
/// Money line of the HUD, x0 y0 x1 y1 in picture heights: the HUD has the same size in 4:3 and 16:9
const MONEY: [f64; 4] = [0.0, 234.0 / 720.0, 160.0 / 720.0, 266.0 / 720.0];
/// Ticks recorded before the first frame
const LEAD: i64 = 16;

/// Whether the camera would be in a wall or outside of the map, by what the plugin says about the start. The body
/// may touch a wall or a floor that is a bit higher in this version of the map
fn no_place(line: &str) -> bool {
    !line.ends_with("ok") && !line.ends_with("BODY IN SOLID")
}

/// Puts the player's CS:GO settings back if the app was closed during a recording
pub fn recover() {
    if !crate::util::process_running("csgo.exe") && let Err(e) = game::restore(true) { log::error!("{e}"); }
}

/// Values of clip.txt, times in ticks from the clip start
#[derive(Default)]
struct Clip {
    /// fr_score_t, fr_score_ct, fr_elapsed: console lines for the plugin
    hud: Vec<String>,
    /// steamid, armor, helmet
    armor: Vec<(String, i32, i32)>,
    /// 1 right, 0 left
    hand: Vec<(i64, i64)>,
    money: Vec<(i64, i64)>,
    fov: Vec<(i64, i64)>,
}

impl Clip {
    fn read(p: &Path) -> Clip {
        let mut c = Clip::default();
        for l in fs::read_to_string(p).unwrap_or_default().lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            let pair = || Some((w.get(1)?.parse().ok()?, w.get(2)?.parse().ok()?));
            match w.first().copied() {
                Some("hand") => c.hand.extend(pair()),
                Some("money") => c.money.extend(pair()),
                Some("fov") => c.fov.extend(pair()),
                Some("armor") if w.len() == 4 => c.armor.push((w[1].into(), w[2].parse().unwrap_or(100), w[3].parse().unwrap_or(1))),
                Some(k @ ("fr_score_t" | "fr_score_ct" | "fr_elapsed")) => c.hud.extend(w.get(1).and_then(|v| v.parse::<f64>().ok()).map(|v| format!("{k} {v}"))),
                _ => {}
            }
        }
        c
    }
}

/// Value that counts at a tick
fn value_at(series: &[(i64, i64)], t: i64) -> Option<i64> {
    series.iter().take_while(|v| v.0 <= t).last().or(series.first()).map(|v| v.1)
}

/// Everything the passes share
struct Plan<'a> {
    s: &'a Shot,
    /// its folder in DATA
    name: String,
    clip: Clip,
    /// ticks that are replayed
    ticks: i64,
    /// way of the picture on every tick, in widths per frame, from the player's view angles
    speed: Vec<f64>,
    /// recorded frames, first and one past the last
    from: usize,
    to: usize,
    /// frames with depth and separate layers, by their number: the switches and a little around them
    layers: Vec<bool>,
    /// the game is seen in these, or they have layers
    wanted: Vec<bool>,
    out: PathBuf,
    raw: PathBuf,
    /// from this frame on the money of the HUD comes from this layer
    money: Vec<(usize, Pic)>,
}

fn threads() -> Result<rayon::ThreadPool, String> {
    let n = std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(2)).clamp(2, 10);
    rayon::ThreadPoolBuilder::new().num_threads(n).build().map_err(|e| e.to_string())
}

/// What `record` tells: number of the moment, whether it is the picture pass, percent of it
pub type On<'a> = &'a (dyn Fn(usize, bool, u64) + Sync);

/// Says that the game has to start again, or that it runs again
pub type Note<'a> = &'a (dyn Fn(Option<String>) + Sync);

/// Records moments, those on the same map in one game. `done` gets the result of every one, on another thread and as soon as
/// its files are there. `over` is set when the game is closed; the last ones may still be on their way then
pub fn record(shots: &[&Shot], on: On, note: Note, done: &(dyn Fn(usize, Result<(), String>) + Sync), over: &AtomicBool) -> Result<(), String> {
    let Some(first) = shots.first() else { return Ok(()) };
    if !install::status(&first.csgo.to_string_lossy()).ready() {
        return Err(t!("the CS:GO tab isn't set up yet: install its parts first").into());
    }
    let (pool, rest) = (threads()?, threads()?);
    let data = first.csgo.join("csgo").join(DATA);
    let _ = fs::remove_dir_all(&data);
    let mut plans: Vec<Option<Plan>> = shots.iter().enumerate().map(|(i, s)| plan(i, s).map_err(|e| done(i, Err(e))).ok()).collect();
    std::thread::scope(|sc| {
        let (tx, rx) = mpsc::channel::<(usize, Plan)>();
        sc.spawn(move || {
            for (i, p) in rx {
                let r = p.join(&rest);
                let _ = fs::remove_dir_all(&p.raw);
                done(i, r);
            }
        });
        let mut game: Option<Game> = None;
        let mut maps: Vec<&str> = Vec::new();
        for s in shots { if !maps.contains(&s.map.as_str()) { maps.push(&s.map); } }
        let mut all = || -> Result<(), String> {
            for (map, picture) in maps.iter().flat_map(|m| [(*m, true), (*m, false)]) {
                if picture && let Some(g) = game.take() { g.quit(false); }
                for (i, slot) in plans.iter_mut().enumerate().filter(|(i, _)| shots[*i].map == map) {
                    let Some(p) = slot else { continue };
                    let t = std::time::Instant::now();
                    let res = p.recorded(&mut game, &pool, picture, &|d| on(i, picture, d), note);
                    stopped()?;
                    log::info!("csgo: {} of moment {} in {:.1} s", if picture { "picture" } else { "hud" }, i + 1, t.elapsed().as_secs_f64());
                    match res {
                        Ok(()) if picture => {}
                        Ok(()) => if let Some(p) = slot.take() { let _ = tx.send((i, p)); },
                        Err(e) => {
                            if let Some(p) = slot.take() { let _ = fs::remove_dir_all(&p.raw); }
                            done(i, Err(e));
                        }
                    }
                }
            }
            Ok(())
        };
        let res = all();
        if let Some(g) = game.take() { g.quit(false); }
        over.store(true, Ordering::SeqCst);
        let _ = fs::remove_dir_all(&data);
        // ends the other thread when it is through
        drop(tx);
        for p in plans.iter().flatten() { let _ = fs::remove_dir_all(&p.raw); }
        res
    })
}

fn plan(i: usize, s: &Shot) -> Result<Plan<'_>, String> {
    if s.map.is_empty() || !s.map.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') { return Err(t!("unknown map {m}", m = s.map)); }
    let data = s.dir.join("data");
    let clip = Clip::read(&data.join("clip.txt"));
    let wanted: Vec<bool> = (0..s.frames).map(|k| s.seen(true, k) || s.layered(k)).collect();
    let (from, end) = wanted.iter().position(|w| *w).zip(wanted.iter().rposition(|w| *w).map(|k| k + 1)).ok_or("CS:GO is not in this clip")?;
    let name = format!("{i}_{}", s.from);
    let speed = put_data(s, &name, &data, &clip, end)?;
    let ticks = speed.len() as i64;
    let out = s.dir.join("csgo");
    let raw = out.join("raw");
    let _ = fs::remove_dir_all(&raw);
    let split = s.play == Play::Split;
    for d in if split { &["raw", "clean", "hudlayer"][..] } else if s.windows.is_empty() { &["raw", "hud"][..] } else { &["raw", "hud", "color", "depth", "hudlayer"] } { fs::create_dir_all(out.join(d)).map_err(|e| e.to_string())?; }
    let to = end.min((ticks * s.fps as i64 / TICK as i64) as usize);
    if from >= to { return Err(t!("the transition starts after the end of the moment").into()); }
    Ok(Plan { s, name, clip, ticks, speed, from, to, layers: (0..to).map(|k| s.layered(k)).collect(), wanted, out, raw, money: Vec::new() })
}

/// Copies the exported moment to the plugin and adds what only the CS:GO side needs. Returns how fast
/// the picture moves on every tick
fn put_data(s: &Shot, name: &str, data: &Path, clip: &Clip, end: usize) -> Result<Vec<f64>, String> {
    let to = s.csgo.join("csgo").join(DATA).join(name);
    let e = |e: std::io::Error| t!("could not write {path}: {e}", path = to.display(), e);
    let _ = fs::remove_dir_all(&to);
    fs::create_dir_all(&to).map_err(e)?;
    let read = |f: &str| fs::read(data.join(f)).map_err(|e| t!("the exported moment has no {f}: {e}", f, e));
    for f in ["players.txt", "weapons.txt", "loadout.txt", "before.bin"] { fs::write(to.join(f), read(f)?).map_err(e)?; }
    // The replay goes on behind the last frame, for the money. It must not find anything there: the clip may end
    // because the player dies, and his own death freezes the game
    let ticks = (end as i64 * TICK as i64 + s.fps as i64 - 1) / s.fps as i64;
    let (bin, events) = cut(read("frames.bin")?, &String::from_utf8_lossy(&read("events.txt")?), ticks);
    fs::write(to.join("frames.bin"), &bin).map_err(e)?;
    fs::write(to.join("events.txt"), events).map_err(e)?;
    let players: Vec<Vec<String>> = fs::read_to_string(data.join("players.txt")).map_err(e)?.lines().map(|l| l.split('\t').map(str::to_string).collect()).collect();
    let pov = players.iter().position(|p| p.get(3).is_some_and(|v| v == "1")).ok_or(t!("the player is not in the exported moment"))?;
    let armor: String = clip.armor.iter().filter_map(|(id, a, h)| Some(format!("{}\t{a}\t{h}\n", players.iter().position(|p| p.get(1) == Some(id))?))).collect();
    fs::write(to.join("armor.txt"), armor).map_err(e)?;

    let damaged = t!("the exported moment is damaged");
    let track = |c: usize| track(&bin, pov, c).filter(|t| !t.is_empty()).ok_or(damaged);
    let feet: Vec<(f64, f64)> = track(2)?.into_iter().zip(track(11)?).collect();
    let cam = fs::read_to_string(s.dir.join("cs2").join("cam.csv")).unwrap_or_default();
    let meta: serde_json::Value = fs::read_to_string(s.dir.join("cs2").join("meta.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let eyes = eyes(&feet, &cam, (meta["fps"].as_f64().unwrap_or(FPS as f64), meta["pose_lag_ticks"].as_f64().unwrap_or(2.0)));
    let lines: String = eyes.iter().enumerate().map(|(t, z)| format!("{z:.3} {}\n", if clip.fov.is_empty() { -1 } else { value_at(&clip.fov, t as i64).unwrap_or(-1) })).collect();
    fs::write(to.join("povcam.txt"), lines).map_err(e)?;
    let fov: Vec<f64> = (0..feet.len()).map(|t| value_at(&clip.fov, t as i64).filter(|f| *f > 0).unwrap_or(90) as f64).collect();
    Ok(speed(&track(6)?, &track(7)?, &fov, s.fps as f64))
}

/// The first `ticks` of an exported moment. Grenades keep their whole flight, which may end later
fn cut(mut bin: Vec<u8>, events: &str, ticks: i64) -> (Vec<u8>, String) {
    if let Some([_, players]) = bin.get(8..16).map(|h| [0, 4].map(|i| i32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]) as i64)).filter(|h| ticks < h[0]) {
        bin[8..12].copy_from_slice(&(ticks as i32).to_le_bytes());
        bin.truncate((16 + ticks * players * 48) as usize);
    }
    let keep = |l: &&str| {
        let mut w = l.split('\t');
        w.next().and_then(|t| t.parse::<i64>().ok()).is_none_or(|t| t < ticks) || w.next().is_some_and(|k| k.starts_with("nade"))
    };
    (bin, events.lines().filter(keep).map(|l| format!("{l}\n")).collect())
}

/// How far the picture moves, in widths per frame, on every tick
fn speed(pitch: &[f64], yaw: &[f64], fov: &[f64], fps: f64) -> Vec<f64> {
    (0..yaw.len()).map(|t| {
        let b = t.saturating_sub(1);
        let turn = (yaw[t] - yaw[b] + 180.0).rem_euclid(360.0) - 180.0;
        let deg = (turn * pitch[t].to_radians().cos()).hypot(pitch[t] - pitch[b]) * TICK / fps;
        deg.to_radians() / 2.0 / (fov[t] / 2.0).to_radians().tan()
    }).collect()
}

/// One value of a player on every tick of frames.bin
fn track(b: &[u8], player: usize, col: usize) -> Option<Vec<f64>> {
    let cell = |i: usize| Some(<[u8; 4]>::try_from(b.get(i * 4..i * 4 + 4)?).ok()?);
    let (n, players) = (i32::from_le_bytes(cell(2)?) as usize, i32::from_le_bytes(cell(3)?) as usize);
    (0..n).map(|t| Some(f32::from_le_bytes(cell(4 + (t * players + player) * 12 + col)?) as f64)).collect()
}

/// Eye height above the feet on every tick: from the CS2 camera, which is drawn `lag` ticks in the past;
/// after its end by the formula of CS:GO. Without a CS2 recording the camera comes from the demo, at 60 fps
fn eyes(feet: &[(f64, f64)], cam: &str, (fps, lag): (f64, f64)) -> Vec<f64> {
    let cam: Vec<(f64, f64)> = cam.lines().skip(1).filter_map(|l| {
        let mut v = l.split(',').map(|v| v.trim().parse::<f64>());
        Some((v.next()?.ok()? * TICK / fps - lag, v.nth(2)?.ok()?))
    }).collect();
    feet.iter().enumerate().map(|(t, (z, duck))| {
        let t = t as f64;
        let i = cam.partition_point(|c| c.0 <= t);
        let eye = match (i.checked_sub(1).map(|i| cam[i]), cam.get(i)) {
            (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0) - z,
            (None, Some(b)) => b.1 - z,
            _ => 64.0 - 18.0 * duck * duck * (3.0 - 2.0 * duck),
        };
        eye.clamp(20.0, 80.0)
    }).collect()
}

/// A folder for commands to the game: its console takes no other letters than English ones for sure
fn console_path(p: &Path) -> Result<String, String> {
    use std::os::windows::ffi::OsStrExt;
    let mut s = p.to_string_lossy().into_owned();
    if !s.is_ascii() {
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = [0u16; 1024];
        let n = unsafe { windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        s = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    }
    if s.is_empty() || !s.is_ascii() { return Err(t!("CS:GO can't record into {path}: choose a folder for frames with English letters only", path = p.display())); }
    Ok(s.replace('\\', "/"))
}

/// Clock of a take: when the plugin started tick 0 and which .cam time clip frame 0 has. A shot is seen one tick
/// after its server tick
fn zero(log: &str) -> Option<f64> {
    let after = |text: &str, from: &str| -> Option<f64> { text[text.rfind(from)? + from.len()..].split_whitespace().next()?.parse().ok() };
    let base = after(log, "server tick of t=0 is ")?;
    let start = &log[log.rfind("[FR] START t=")?..];
    let line = start.split_once('\n')?.0;
    Some(after(line, " time ")? - (after(line, "server tick ")? - base) / TICK + 1.0 / TICK)
}

impl Plan<'_> {
    /// One pass, in the game that is running or in a new one. A game that hangs is started again
    fn recorded(&mut self, game: &mut Option<Game>, pool: &rayon::ThreadPool, picture: bool, on: &(dyn Fn(u64) + Sync), note: Note) -> Result<(), String> {
        let mut tries = 0;
        if let Some(g) = game.take_if(|g| g.full()) { g.quit(false); }
        loop {
            stopped()?;
            on(0);
            let res = match game.take().map_or_else(|| Game::start(self.s), Ok) {
                Ok(g) => {
                    let res = self.pass(&g, pool, picture, on);
                    match &res {
                        Ok(()) => *game = Some(g),
                        Err(e) => g.quit(matches!(e, Fail::Hung(_))),
                    }
                    res
                }
                Err(e) => Err(e),
            };
            match res {
                Ok(()) => {
                    if tries > 0 { note(None); }
                    return Ok(());
                }
                Err(Fail::Error(e)) => return Err(e),
                Err(Fail::Hung(why)) if tries < 2 => {
                    tries += 1;
                    note(Some(t!("CS:GO got stuck ({why}). I start it again, try {n} of 3. What is recorded already stays.", why, n = tries + 1)));
                }
                Err(Fail::Hung(why)) => return Err(t!("CS:GO got stuck three times ({why})", why)),
            }
        }
    }

    /// First and last frame of every stretch with layers
    fn stretches(&self) -> Vec<(usize, usize)> {
        let mut k = 0;
        let runs = self.layers.chunk_by(|a, b| a == b).map(|c| { k += c.len(); (c[0], k - c.len(), k - 1) });
        runs.filter(|r| r.0).map(|r| (r.1, r.2)).collect()
    }

    /// Where the frame rate changes in the picture pass, tick and command. The rates are multiples of each other, so
    /// going up keeps one raw frame on every clip frame; going down may leave them a little off, and waits until
    /// nothing sharp is needed
    fn rates(&self, begin: i64) -> Vec<(i64, String)> {
        let (sub, fast_sub) = (SUB / self.s.times(), SUB_FAST / self.s.times());
        let tick = |k: f64| (k * TICK / self.fps()) as i64;
        let around = self.blur() / 2.0 + 1.0;
        let (mut out, mut now) = (Vec::new(), 0);
        let Some(first) = (self.from..self.to).find(|k| self.blurred(*k)) else { return out };
        let last = (self.from..self.to).rfind(|k| self.blurred(*k)).unwrap_or(first);
        let (first, last) = (tick(first as f64 - around).max(begin), tick(last as f64 + around) + 1);
        let still: Vec<(i64, i64)> = self.stretches().iter().map(|w| (tick(w.0 as f64) - 1, tick(w.1 as f64 + 1.0) + 1)).collect();
        for t in first..self.ticks {
            let at = |t: i64| (t.max(0) as usize).min(self.speed.len());
            let near = &self.speed[at(t - 2)..at(t + 2 * tick(around))];
            let fast = t <= last && near.iter().any(|v| *v > STEP * sub as f64);
            let rate = if fast || (now == fast_sub && still.iter().any(|w| t >= w.0 && t < w.1)) { fast_sub } else { sub };
            if rate != now { out.push((t, format!("host_framerate {}", self.s.fps as usize * rate))); }
            now = rate;
        }
        out
    }

    /// Whether the picture of a frame gets motion blur here. The switches blur their own frames
    fn blurred(&self, k: usize) -> bool {
        self.blur() > 0.0 && self.s.seen(true, k) && !self.s.sharp(k)
    }

    fn split(&self) -> bool {
        self.s.play == Play::Split
    }

    /// Exposure in frames
    fn blur(&self) -> f64 {
        (self.s.blur as f64).clamp(0.0, 4.0 * self.s.times() as f64)
    }

    fn fps(&self) -> f64 {
        self.s.fps as f64
    }

    fn pass(&mut self, g: &Game, pool: &rayon::ThreadPool, picture: bool, on: &(dyn Fn(u64) + Sync)) -> Result<(), Fail> {
        let name = if picture { "picture" } else { "hud" };
        let raw = self.raw.join(name);
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).map_err(|e| e.to_string())?;
        let path = console_path(&raw)?;
        let mut set: Vec<String> = game::CLIENT.iter().map(|(k, v)| format!("{k} {v}")).collect();
        // the weapon in the same place as in CS2
        if let Ok(v) = fs::read_to_string(self.s.dir.join("data").join("viewmodel.txt")) { set.extend(v.lines().filter(|l| VIEWMODEL.iter().any(|n| l.starts_with(n))).map(String::from)); }
        if let Some(c) = fs::read_to_string(self.s.dir.join("data").join("crosshair.json")).ok().and_then(|j| crosshair::commands(&j, self.s.height)) { set.extend(c); }
        set.extend([format!("cl_predict {}", picture as i32), format!("fr_host {}", !picture as i32)]);
        // some of them only change for a spectator, some only with cheats
        g.con(&["fr_stop", "sv_cheats 1", "jointeam 1 1"], 1000)?;
        g.con(&set, 300)?;

        let start = self.from as i64 * TICK as i64 / self.s.fps as i64;
        // a player outside of the world of this map freezes the game
        let at = g.mark();
        g.con(&[format!("fr_load {DATA}/{}", self.name), format!("fr_check {start}")], 300)?;
        let log = g.wait("CHECK pov start", at, 60, &mut |_| Ok(0))?;
        let line = log.lines().rfind(|l| l.contains("CHECK pov start")).unwrap_or_default().trim().to_string();
        if !line.ends_with("ok") { log::warn!("{line}"); }
        if let Some(l) = log.lines().rfind(|l| l.contains("[FR] WALLS")) { log::warn!("{}", l.trim()); }
        if no_place(&line) {
            return Err(t!("the player stands where the CS:GO version of this map has no room, this moment can't be replayed").into());
        }
        // a fast clock: the chat lines about the bots fade out
        g.con(&["host_framerate 10", "fr_setup"], 300)?;
        g.wait("[FR] READY", at, 60, &mut |_| Ok(0))?;
        std::thread::sleep(std::time::Duration::from_secs(2));

        let hand = |t: i64| value_at(&self.clip.hand, t).unwrap_or(1);
        // the game keeps the old number for 3 s after a kill: one value for the whole pass, the others are recorded
        // behind its end
        let money = value_at(&self.clip.money, start).unwrap_or(-1);
        let later: Vec<(i64, i64)> = if picture { Vec::new() } else { self.clip.money.iter().copied().filter(|m| m.0 > start && m.0 < self.ticks).collect() };
        let mine = recorded(picture, self.layers.contains(&true));
        let other: Vec<&str> = STREAMS.into_iter().filter(|s| !mine.contains(s)).collect();
        let streams = |list: &[&str], on: i32| list.iter().map(|s| format!("mirv_streams edit {s} record {on}")).collect::<Vec<_>>();
        let awards = !picture as i32;
        let mut set = vec!["fr_at clear".to_string(), format!("cl_righthand {}", hand(0)), format!("fr_money {money}"), format!("mp_playercashawards {awards}"), format!("mp_teamcashawards {awards}"), format!("fr_preroll {}", if picture { 256 } else { 1200 })];
        if cfg!(test) && std::env::var_os("KEEP").is_some() { set.push("fr_debug 1".into()); }
        set.extend(self.clip.hud.iter().cloned());
        // where the frames of a steady 60 fps clock lie, from a short recording of the camera alone
        set.extend(streams(&other, 0));
        set.extend(streams(mine, 0));
        set.extend(["mirv_streams record startMovieWav 0".into(), format!("mirv_streams record name \"{path}/probe\""), "host_framerate 60".into()]);
        g.con(&set, 400)?;
        g.con(&["mirv_streams record start"], 300)?;
        g.con(&["mirv_streams record end"], 400)?;
        let mut probe = Take::new(raw.join("probe").join("take0000"), &[], self.s.fps, 0, Vec::new());
        probe.refresh();
        let phase = probe.cam.last().ok_or(t!("HLAE recorded no camera in CS:GO"))?[0];
        let mut set = streams(mine, 1);
        set.extend([format!("mirv_streams record startMovieWav {}", picture as i32), format!("mirv_streams record name \"{path}\""), format!("fr_phase {phase:.6}")]);

        let begin = start - LEAD;
        let mut plan = vec![(begin - TICK as i64, format!("host_framerate {}", self.s.fps)), (begin, "mirv_streams record start".into()), (self.ticks, "mirv_streams record end".into())];
        let mut pauses = Vec::new();
        if picture {
            plan.extend(self.rates(begin));
            // depth only where it is needed: off in between
            let tick = |k: usize| k as i64 * TICK as i64 / self.s.fps as i64;
            let shown = |t: i64| (t - 1) as f64 * self.fps() / TICK;
            let mut off = Some(begin + 2).filter(|_| self.layers.get(self.from) == Some(&false));
            for (a, b) in self.stretches() {
                let on = tick(a) - 4;
                // a short gap keeps its depth
                if let Some(off) = off.filter(|t| t + 8 < on) {
                    plan.extend([(off, "mirv_streams edit frdepth record 0".into()), (on, "mirv_streams edit frdepth record 1".into())]);
                    pauses.push((shown(off), shown(on)));
                }
                off = Some(tick(b + 1) + 3);
            }
            if let Some(off) = off.filter(|t| *t < self.ticks && self.layers.contains(&true)) {
                plan.push((off, "mirv_streams edit frdepth record 0".into()));
                pauses.push((shown(off), f64::MAX));
            }
        }
        let mut end = self.ticks + 2;
        for (_, v) in &later {
            plan.extend([(end, format!("fr_money {v}")), (end + 230, "mirv_streams record start".into()), (end + 240, "mirv_streams record end".into())]);
            end += 245;
        }
        plan.extend(self.clip.hand.iter().filter(|h| h.0 > 0 && h.0 < self.ticks).map(|h| (h.0, format!("cl_righthand {}", h.1))));
        plan.extend([(end, "host_framerate 0".into()), (end + 1, "echo FR_DONE".into())]);
        set.extend(plan.iter().map(|(t, c)| format!("fr_at {t} {c}")));
        // a third of 60: fast up to the first recorded frame, on the same clock
        set.push("host_framerate 20".into());
        g.con(&set, 200)?;

        let at = g.mark();
        g.con(&["fr_play 0"], 100)?;
        let mut take = Take::new(raw.join("take0000"), mine, self.s.fps, self.from, self.layers.clone());
        take.pauses = pauses;
        g.wait("[FR] START", at, 60, &mut |_| Ok(0))?;
        let log = g.wait("FR_DONE", at, 1800, &mut |log| {
            if take.zero.is_none() { take.zero = zero(log); }
            Ok(self.make(&mut take, pool, picture, false, on)?)
        })?;
        g.con(&["host_framerate 0", "fr_at clear", "fr_stop"], 500)?;
        for l in log.lines().filter(|l| l.contains("[FR]") && ["ERROR", "forced", "once more", "END"].iter().any(|k| l.contains(k))) { log::info!("{name}: {}", l.trim()); }
        self.make(&mut take, pool, picture, true, on)?;
        if take.next < self.to { return Err(t!("CS:GO recorded only {n} of {all} frames", n = take.next, all = self.to).into()); }

        if picture {
            self.camera(&take)?;
            self.sound(&raw.join("take0000").join("audio.wav"), (self.from as f64 - take.at(0)) / self.fps())?;
        } else {
            self.money = later.iter().enumerate().map(|(i, m)| {
                let t = Take::new(raw.join(format!("take{:04}", i + 1)), mine, self.s.fps, 0, Vec::new());
                let l = frames::layer(&frames::tga(&t.file("frhudb", 2))?, &frames::tga(&t.file("frhudw", 2))?);
                Ok(((m.0 * self.s.fps as i64 + TICK as i64 - 1) as usize / TICK as usize + 2, l))
            }).collect::<Result<_, String>>()?;
        }
        let _ = fs::remove_dir_all(&raw);
        Ok(())
    }

    /// Makes the clip frames that the recording has by now, returns how many
    fn make(&self, take: &mut Take, pool: &rayon::ThreadPool, picture: bool, finished: bool, on: &(dyn Fn(u64) + Sync)) -> Result<usize, String> {
        take.refresh();
        let half = if picture { self.blur() / 2.0 } else { 0.0 };
        let ready = take.ready(self.to, half, finished)?;
        for part in ready.chunks(pool.current_num_threads()) {
            stopped()?;
            let t: &Take = take;
            pool.install(|| part.par_iter().try_for_each(|r| if picture { self.picture(t, r) } else { self.hud(t, r) }))?;
            take.made(part[part.len() - 1].k + 1, half);
            // the game starts and the bots get ready in the first part of it
            on(10 + ((take.next - self.from) * 90 / (self.to - self.from)) as u64);
        }
        Ok(ready.len())
    }

    fn hud(&self, t: &Take, r: &Raw) -> Result<(), String> {
        let l = frames::layer(&frames::tga(&t.file("frhudb", r.sharp))?, &frames::tga(&t.file("frhudw", r.sharp))?);
        if (l.w, l.h) != (self.s.width as usize, self.s.height as usize) {
            return Err(t!("CS:GO recorded {w}x{h} instead of {want}: the window doesn't fit on the screen", w = l.w, h = l.h, want = format!("{}x{}", self.s.width, self.s.height)));
        }
        if !self.wanted[r.k] { return Ok(()); }
        if screen::due() && let Ok(under) = frames::load(&self.under(r.k)) {
            let p = frames::over(&l, under);
            screen::show(p.w, p.h, p.ch, &p.px);
        }
        frames::save(&self.raw.join(format!("layer{:05}.png", r.k)), &l)
    }

    fn picture(&self, t: &Take, r: &Raw) -> Result<(), String> {
        let name = format!("{:05}.png", r.k);
        if !self.wanted[r.k] { return Ok(()); }
        if self.layers[r.k] {
            frames::save(&self.out.join("color").join(&name), &frames::tga(&t.file("frclean", r.sharp))?)?;
            frames::save_depth(&self.out.join("depth").join(&name), &frames::exr(&t.file("frdepth", r.sharp))?, t.cam[r.sharp][7])?;
        }
        if !self.own_under(r.k) { return Ok(()); }
        let mut parts: Vec<(PathBuf, f64)> = r.around.iter().map(|(i, d)| (t.file("frclean", *i), frames::weight(d - t.early(), self.blur()) * t.length(*i))).filter(|p| p.1 > 0.0).collect();
        if parts.is_empty() { parts.push((t.file("frclean", r.sharp), 1.0)); }
        let p = frames::blend(&parts, t.step(r.sharp, self.s.width))?;
        if screen::due() { screen::show(p.w, p.h, p.ch, &p.px); }
        frames::save(&self.under(r.k), &p)
    }

    /// File of the picture that comes under the HUD
    fn under(&self, k: usize) -> PathBuf {
        let name = format!("{k:05}.png");
        if self.split() { self.out.join("clean").join(name) } else if self.own_under(k) { self.raw.join(format!("under{name}")) } else { self.out.join("color").join(name) }
    }

    /// Whether the picture under the HUD is another one than color/
    fn own_under(&self, k: usize) -> bool {
        self.blurred(k) || !self.layers[k]
    }

    /// hud/ and hudlayer/ from the two passes; clean/ is there already
    fn join(&self, pool: &rayon::ThreadPool) -> Result<(), String> {
        pool.install(|| (self.from..self.to).into_par_iter().try_for_each(|k| {
            stopped()?;
            if !self.wanted[k] { return Ok(()); }
            let name = format!("{k:05}.png");
            let mut layer = frames::load(&self.raw.join(format!("layer{name}")))?;
            if let Some((_, m)) = self.money.iter().rfind(|m| k >= m.0) { frames::paste(&mut layer, m, MONEY); }
            if self.layers[k] || self.split() { frames::save(&self.out.join("hudlayer").join(&name), &layer)?; }
            if self.split() { return Ok(()); }
            frames::save(&self.out.join("hud").join(&name), &frames::over(&layer, frames::load(&self.under(k))?))
        }))
    }

    /// cam.csv and the two meta.json. The raw frames are gone by now, their times are not
    fn camera(&self, t: &Take) -> Result<(), String> {
        let mut near: HashMap<usize, usize> = HashMap::new();
        for i in 0..t.cam.len() {
            let k = t.at(i).round().max(0.0) as usize;
            let far = |i: usize| (t.at(i) - k as f64 - t.early()).abs();
            if near.get(&k).is_none_or(|j| far(i) < far(*j)) { near.insert(k, i); }
        }
        let wrap = |a: f64| (a + 180.0).rem_euclid(360.0) - 180.0;
        let mut csv = "frame,x,y,z,pitch,yaw,roll,fov_h\n".to_string();
        for k in self.from..self.to {
            let &i = near.get(&k).ok_or("no camera")?;
            let [_, x, y, z, roll, pitch, yaw, fov] = t.cam[i];
            csv += &format!("{k},{x:.4},{y:.4},{z:.4},{:.5},{:.5},{roll:.5},{fov:.5}\n", wrap(pitch), wrap(yaw));
        }
        let e = |e: std::io::Error| e.to_string();
        fs::write(self.out.join("cam.csv"), csv).map_err(e)?;
        let depth = serde_json::json!({ "encoding": "log16", "far": frames::FAR, "sky": null, "distance": "axis" });
        if self.layers.contains(&true) { fs::write(self.out.join("depth").join("meta.json"), depth.to_string()).map_err(e)?; }
        let off = near.get(&self.from).map_or(0.0, |i| (t.at(*i) - self.from as f64) / self.fps() * 1000.0);
        let meta = serde_json::json!({
            "fps": self.s.fps, "width": self.s.width, "height": self.s.height, "frames": self.to, "first_frame": self.from,
            "windows": self.s.windows, "t0_error_ms": (off * 100.0).round() / 100.0, "first_tick": self.s.from, "map": self.s.map,
        });
        fs::write(self.out.join("meta.json"), meta.to_string()).map_err(e)
    }

    /// audio.wav from the clip start (silent before the first recorded frame), its loudest peak at -1 dB.
    /// `skip`: seconds recorded before that frame
    fn sound(&self, wav: &Path, skip: f64) -> Result<(), String> {
        let len = (self.to - self.from) as f64 / self.fps();
        let run = |rest: &[&str]| {
            let mut cmd = Command::new(&self.s.ffmpeg);
            cmd.args(["-hide_banner", "-y", "-ss", &format!("{skip:.5}"), "-t", &format!("{len:.5}"), "-i"]).arg(wav).args(rest);
            crate::util::no_window(&mut cmd);
            cmd.output().map_err(|e| t!("couldn't start ffmpeg: {e}", e))
        };
        let v = String::from_utf8_lossy(&run(&["-af", "volumedetect", "-f", "null", "-"])?.stderr).into_owned();
        let peak = v.split("max_volume: ").nth(1).and_then(|r| r.split_whitespace().next()?.parse::<f64>().ok());
        let gain = peak.filter(|p| *p > -60.0).map_or(0.0, |p| -1.0 - p);
        let chain = format!("aresample=48000,volume={gain:.2}dB,adelay={}S:all=1", self.from * 48000 / self.s.fps as usize);
        let out = self.out.join("audio.wav");
        let r = run(&["-af", &chain, "-ac", "2", &out.to_string_lossy()])?;
        if !r.status.success() { return Err(t!("ffmpeg error: {err}", err = String::from_utf8_lossy(&r.stderr).lines().last().unwrap_or_default().to_string())); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_camera_in_a_wall_is_no_place() {
        let said = |w: &str| no_place(&format!("[FR] CHECK pov start {w}"));
        assert!(!said("ok") && !said("BODY IN SOLID"));
        assert!(said("EYE IN SOLID") && said("OUTSIDE THE WORLD") && no_place(""));
    }

    #[test]
    fn only_the_used_streams_are_recorded() {
        assert_eq!(recorded(true, false), ["frclean"]);
        assert_eq!(recorded(true, true), ["frclean", "frdepth"]);
        assert_eq!(recorded(false, true), ["frhudb", "frhudw"]);
        assert!([(true, false), (true, true), (false, false)].iter().all(|(p, l)| recorded(*p, *l).iter().all(|s| STREAMS.contains(s))));
    }

    #[test]
    fn clock_of_a_take() {
        let log = "[FR] play from t=0 (simulated from t=-256), server tick of t=0 is 1000\n[FR] START t=0 server tick 1000 time 15.6250\n[FR] x\n";
        assert_eq!(zero(log), Some(15.640625));
        assert_eq!(zero("[FR] play from t=0, server tick of t=0 is 1000\n[FR] START t=0 server"), None);
    }

    #[test]
    fn nothing_behind_the_end() {
        let mut bin: Vec<u8> = [0x31524643, 1, 3, 1].iter().flat_map(|v: &i32| v.to_le_bytes()).collect();
        bin.extend((0..36).flat_map(|v| (v as f32).to_le_bytes()));
        let (b, e) = cut(bin.clone(), "0\tshot\t0\n2\tkill\t1\t0\n2\tnadeboom\t1\n", 2);
        assert_eq!(track(&b, 0, 1).unwrap(), [1.0, 13.0]);
        assert_eq!(b.len(), 16 + 96);
        assert_eq!(e, "0\tshot\t0\n2\tnadeboom\t1\n");
        assert_eq!(cut(bin.clone(), "", 9).0, bin);
    }

    #[test]
    fn eye_height_from_the_camera() {
        let e = eyes(&[(0.0, 0.0), (0.0, 0.0), (0.0, 1.0)], "frame,x,y,z\n0,0,0,60\n0.9375,0,0,64\n", (60.0, 0.0));
        assert_eq!(e, [60.0, 64.0, 46.0]);
    }

    struct Print;
    impl log::Log for Print {
        fn enabled(&self, m: &log::Metadata) -> bool { m.level() <= log::Level::Info }
        fn log(&self, r: &log::Record) { if r.target().contains("csgo") { println!("{}: {}", r.level(), r.args()); } }
        fn flush(&self) {}
    }

    /// CLIPFORGE_CSGO_TEST: folder with data/ (and clip.txt) and cs2/ of a recorded moment; csgo/ is written into it.
    /// CLIPFORGE_CSGO_SHOT: json with demo, steamid, map, from, to, mode, play, windows, blur, width, height, hq, csgo, hlae, ffmpeg
    #[test]
    #[ignore]
    fn records() {
        let _ = log::set_logger(&Print).map(|_| log::set_max_level(log::LevelFilter::Info));
        let dir = PathBuf::from(std::env::var("CLIPFORGE_CSGO_TEST").unwrap());
        let j: serde_json::Value = serde_json::from_str(&std::env::var("CLIPFORGE_CSGO_SHOT").unwrap()).unwrap();
        let (text, num) = (|k: &str| j[k].as_str().unwrap_or_default().to_string(), |k: &str| j[k].as_i64().unwrap());
        let s = Shot {
            demo: text("demo"), steamid: text("steamid"), map: text("map"), from: num("from"), to: num("to"), fps: FPS,
            frames: ((num("to") - num("from")) * 60 / 64) as usize, kills: Vec::new(),
            mode: serde_json::from_value(j["mode"].clone()).unwrap_or_default(),
            play: serde_json::from_value(j["play"].clone()).unwrap_or_default(),
            windows: serde_json::from_value(j["windows"].clone()).unwrap(),
            width: num("width") as u32, height: num("height") as u32, hq: j["hq"] == true, blur: j["blur"].as_f64().unwrap() as f32,
            dir, cs2: PathBuf::new(), csgo: text("csgo").into(), hlae: text("hlae").into(), ffmpeg: text("ffmpeg").into(),
        };
        let t = std::time::Instant::now();
        let last = std::sync::Mutex::new(100);
        let on = |_: usize, picture: bool, d: u64| {
            let mut l = last.lock().unwrap();
            if *l != d { println!("{:6.1} s  picture {picture} {d}%", t.elapsed().as_secs_f64()); *l = d; }
        };
        record(&[&s], &on, &|n| println!("{n:?}"), &|_, r| r.unwrap(), &AtomicBool::new(false)).unwrap();
        println!("{:.1} s", t.elapsed().as_secs_f64());
    }
}
