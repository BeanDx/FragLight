// Render job from the picked moments and clip settings: clips with trimming and cut gaps, damage,
// victim POV replays, post-round reaction, voice chat, skins. Then the system check,
// HLAE/ffmpeg/ReShade and rec::render.
//
// "FragLight HUD" and key frames are drawn by hud.rs; the spawn fly-around ("post-round reaction") is an
// HLAE camera path built from the player's position (cine.cjs). Clips can come from several demos (a reel,
// reel.rs), each with its own player, roster and skins, all recorded in one CS2 session. The only music so far is the Pixel world tracks (rec/pixel.rs).
use crate::clip::{ClipSettings, dead_time};
use crate::demo::{Clip, Hurt, Member, Parsed};
use crate::hud::{HudBox, Nick, Place};
use crate::rec::host::Sink;
use crate::skincat::Choice;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

const TICK: f64 = 64.0;
const STEAM64_BASE: u64 = 76561197960265728;
const TAIL_DELAY: i64 = 64;
/// a camera path point roughly every 0.1 s; HLAE smooths the curve in between
const STEP: f64 = 6.0;

/// Demo and player whose moments go into the render
#[derive(Clone, Default)]
pub struct Source {
    pub demo: String,
    pub player: String,
    /// player slot in the demo (1..=10)
    pub slot: u32,
    pub roster: Vec<Member>,
    pub hurts: Vec<Hurt>,
    /// picked moments, by round
    pub clips: Vec<Clip>,
    pub skins: Choice,
}

impl Source {
    pub fn of(p: &Parsed, player: &str, rounds: &BTreeSet<u32>, skins: Choice) -> Result<Source, String> {
        let slot = p.players.iter().find(|x| x.id == player).and_then(|x| x.slot).filter(|s| (1..=10).contains(s));
        let Some(slot) = slot else {
            return Err(t!("Couldn't find the player's slot in the demo - try another demo").into());
        };
        Ok(Source {
            demo: p.path.clone(),
            player: player.to_string(),
            slot,
            roster: p.roster.clone(),
            hurts: p.hurts.clone(),
            clips: p.clips.iter().filter(|c| c.steamid == player && rounds.contains(&c.round)).cloned().collect(),
            skins,
        })
    }

    /// Reel moments from other demos: one source per "demo + player" pair, in the order they were added
    pub fn from_reel(list: &[crate::reel::Entry]) -> Vec<Source> {
        let mut out: Vec<Source> = Vec::new();
        for e in list {
            let sid = &e.clip.steamid;
            if let Some(s) = out.iter_mut().find(|s| s.demo == e.demo && &s.player == sid) {
                s.clips.push(e.clip.clone());
                s.hurts.extend(e.hurts.iter().cloned());
                continue;
            }
            out.push(Source {
                demo: e.demo.clone(),
                player: sid.clone(),
                slot: e.slot,
                roster: e.roster.clone(),
                hurts: e.hurts.clone(),
                clips: vec![e.clip.clone()],
                skins: crate::skincat::choice(&e.demo, sid),
            });
        }
        for s in &mut out {
            s.clips.sort_by_key(|c| c.round);
        }
        out
    }

    /// The player's name in this demo
    fn name(&self) -> &str {
        let own = self.roster.iter().find(|m| m.id == self.player).map(|m| m.name.as_str()).filter(|n| !n.is_empty());
        own.or_else(|| self.clips.first().map(|c| c.name.as_str())).unwrap_or("")
    }

    /// Voice chat mask (voicePayload): (indices, indicesHigh)
    fn voice(&self, mode: &str) -> (i64, i64) {
        let me = self.roster.iter().find(|m| m.id == self.player).map(|m| m.team);
        let mask = |team: bool| self.roster.iter().filter(|m| m.slot > 0 && (Some(m.team) == me) == team).fold(0i64, |a, m| a | (1 << (m.slot - 1)));
        match mode {
            "team" => (mask(true), 0),
            "enemy" => (mask(false), 0),
            "all" => (-1, -1),
            _ => (0, 0),
        }
    }
}

pub struct Input {
    /// the first one is usually the open demo, then the other demos of the reel
    pub sources: Vec<Source>,
    /// moments inside a demo go like this: (demo, player, round). The ones that aren't here go after
    /// them, in the order of the match
    pub order: Vec<(String, String, u32)>,
    pub clip: ClipSettings,
    pub hlae: String,
    pub cs2: String,
    pub out: String,
    pub start_key: String,
    /// working hardware encoder, if one was found
    pub gpu: Option<String>,
}

/// A piece of a moment: copy of the clip with fields for render.rs
#[derive(Clone)]
struct Part {
    c: Clip,
    group: Option<u32>,
    part: usize,
    parts: usize,
}

/// "Cut gaps": a moment is split into pieces and the middle between distant kills is dropped
fn split_gaps(c: &Clip, group: u32) -> Vec<Part> {
    let raw = if c.raw_ticks.is_empty() { &c.kill_ticks } else { &c.raw_ticks };
    let mut pairs: Vec<(i64, Option<String>)> = raw.iter().enumerate().map(|(j, t)| (*t, c.victims.get(j).cloned())).collect();
    pairs.sort_by_key(|p| p.0);
    let cuts: Vec<(i64, i64)> = pairs.windows(2).filter_map(|p| dead_time(p[0].0, p[1].0)).collect();
    if cuts.is_empty() {
        return vec![Part { c: c.clone(), group: None, part: 0, parts: 1 }];
    }
    let mut bounds = Vec::new();
    let mut s = c.start;
    for (from, to) in cuts {
        bounds.push((s, from));
        s = to;
    }
    bounds.push((s, c.end));
    let n = bounds.len();
    bounds
        .into_iter()
        .enumerate()
        .map(|(part, (start, end))| {
            let mine: Vec<&(i64, Option<String>)> = pairs.iter().filter(|p| p.0 >= start && p.0 <= end).collect();
            let mut k = c.clone();
            k.start = start;
            k.end = end;
            k.kills = mine.len() as u32;
            k.kill_ticks = mine.iter().map(|p| p.0).collect();
            k.raw_ticks = k.kill_ticks.clone();
            k.victims = mine.iter().map(|p| p.1.clone().unwrap_or_default()).collect();
            k.hs_ticks = c.hs_ticks.iter().copied().filter(|t| *t >= start && *t <= end).collect();
            k.shot_ticks = c.shot_ticks.iter().copied().filter(|t| *t >= start && *t <= end).collect();
            Part { c: k, group: Some(group), part, parts: n }
        })
        .collect()
}

/// What is recorded of a moment
fn parts_of(c: &Clip, cs: &ClipSettings, group: u32) -> Vec<Part> {
    let mut c = c.clone();
    if cs.trim {
        c.start = (c.start + ((1.5 - cs.pad.before) * TICK).round() as i64).max(0);
        c.end += ((cs.pad.after - 2.0) * TICK).round() as i64;
    } else {
        c.start = (c.start - 192).max(0);
        c.end += 192;
    }
    if cs.cut_gaps { split_gaps(&c, group) } else { vec![Part { c, group: None, part: 0, parts: 1 }] }
}

/// Seconds a moment takes in the video, about: slow motion and the like aren't counted
pub fn seconds(c: &Clip, cs: &ClipSettings) -> f64 {
    use crate::rec::render::{REPLAY_LEAD, REPLAY_TAIL};
    let mut s = parts_of(c, cs, 0).iter().map(|p| p.c.end - p.c.start).sum::<i64>() as f64 / TICK;
    if cs.fx.cam_victim {
        s += c.kill_ticks.len() as f64 * (REPLAY_LEAD + REPLAY_TAIL) as f64 / TICK;
    }
    if cs.fx.voice_tail && cs.voice != "none" && c.ends_round && c.respawn.is_some() {
        s += cs.tail_secs as f64;
    }
    s
}

// Right after a match people quit, and the clip would end with the player's body standing there without them
fn cut_at_leaving(c: &mut Value, over: Option<u32>, left: Option<u32>) {
    let end = c["end"].as_i64().unwrap_or(0);
    if let Some(over) = over.filter(|&o| (o as i64) < end) {
        c["over"] = json!(over);
        if let Some(l) = left.map(|l| l as i64 - 8).filter(|&l| l < end) {
            c["end"] = json!(l.max(over as i64 + 8));
        }
    }
}

fn account_id(steamid: &str) -> u64 {
    steamid.parse::<u64>().map_or(0, |v| v.saturating_sub(STEAM64_BASE))
}

/// Edit pack: every finished video starts with a camera flight, so its first clip starts early enough for one before
/// the first kill. The path itself is made in start(), "start" is where the clip goes back to when there's none.
fn room_for_flights(clips: &mut [Value], src: &[usize], merged: bool) {
    use crate::flyin::{CALM, LEAST, TICKS};
    for i in 0..clips.len() {
        let same = i > 0 && !clips[i]["group"].is_null() && clips[i]["group"] == clips[i - 1]["group"];
        if i > 0 && (merged || same) {
            continue;
        }
        let Some(kill) = clips[i]["killTicks"].as_array().and_then(|k| k.iter().filter_map(Value::as_i64).min()) else { continue };
        let start = clips[i]["start"].as_i64().unwrap_or(0);
        // the recording of the clip before it has to be over by then
        // (one from later in the match doesn't matter, the game goes back after it)
        let before = if i > 0 && src[i] == src[i - 1] { clips[i - 1]["end"].as_i64().unwrap_or(0) } else { 0 };
        let free = if before > 0 && before <= start { before + 192 } else { 256 };
        let from = start.min((kill - CALM - TICKS).max(free));
        let to = (from + TICKS).min(kill - CALM);
        if to - from >= LEAST {
            clips[i]["start"] = json!(from);
            clips[i]["flyReq"] = json!({ "to": to, "start": start });
        }
    }
}

    /// Job clips as render::Clip JSON plus the source index of each
fn clips(inp: &Input) -> Result<(Vec<Value>, Vec<usize>), String> {
    let cs = &inp.clip;
    let multi = inp.sources.iter().map(|s| s.demo.as_str()).collect::<BTreeSet<_>>().len() > 1;
    // teammates of one player are enemies of another: then every clip has its own voice chat
    let voices = inp.sources.iter().map(|s| s.voice(&cs.voice)).collect::<BTreeSet<_>>().len() > 1;
    let mut out = Vec::new();
    let mut src = Vec::new();
    let mut gi = 0u32;
    // demo after demo, and inside a demo all its players together
    let mut order: Vec<(usize, usize, i64, usize, &Clip)> = Vec::new();
    for (si, so) in inp.sources.iter().enumerate() {
        let first = inp.sources.iter().position(|s| s.demo == so.demo).unwrap_or(si);
        let place = |c: &Clip| inp.order.iter().position(|o| o.0 == so.demo && o.1 == so.player && o.2 == c.round).unwrap_or(usize::MAX);
        order.extend(so.clips.iter().filter(|c| c.steamid == so.player).map(|c| (first, place(c), c.start, si, c)));
    }
    order.sort_by_key(|o| (o.0, o.1, o.2, o.3));
    for (.., si, c0) in order {
        let so = &inp.sources[si];
        let slot_of = |id: &str| so.roster.iter().find(|m| m.id == id).map(|m| m.slot);
        let vo = so.voice(&cs.voice);
        let parts = parts_of(c0, cs, gi);
        gi += 1;
        for pt in parts {
            let c = &pt.c;
            let hits: Vec<Value> = so
                .hurts
                .iter()
                .filter(|h| h.steamid == c.steamid && c.victims.contains(&h.victim) && h.tick >= c.start && h.tick <= c.end)
                .map(|h| json!({ "tick": h.tick, "dmg": h.dmg, "head": h.head }))
                .collect();
            let mut j = json!({
                "accountId": account_id(&c.steamid),
                "name": c.name,
                "round": c.round,
                "start": c.start,
                "end": c.end,
                "slot": so.slot,
                "killTicks": c.kill_ticks,
                "hits": hits,
                "hsTicks": c.hs_ticks,
                "shotTicks": c.shot_ticks,
                "endsRound": c.ends_round && pt.part + 1 == pt.parts,
            });
            if let Some(g) = pt.group {
                j["group"] = json!(g);
            }
            if multi {
                j["demo"] = json!(so.demo);
            }
            if multi || voices {
                j["voice"] = json!([vo.0, vo.1]);
            }
        // "Post-round reaction": after the clip and replays comes the next round's spawn (last piece only)
            if cs.fx.voice_tail && cs.voice != "none" && c.ends_round && pt.part + 1 == pt.parts {
                if let Some(r) = c.respawn {
                    let from = r + TAIL_DELAY;
                    let mut to = from + cs.tail_secs as i64 * 64;
                    if let Some(n) = c.next_start {
                        to = to.min(n - 8);
                    }
                    if to - from >= 64 {
                        j["tail"] = json!({ "from": from, "to": to });
                    }
                }
            }
            // edit pack: the moment's last kill once more from a third-person camera (the shot is picked in start())
            if cs.fx.edit_fx && cs.fx.edit_side && pt.part + 1 == pt.parts {
                let raw = if c.raw_ticks.is_empty() { &c.kill_ticks } else { &c.raw_ticks };
                if let Some((k, &kill)) = raw.iter().enumerate().max_by_key(|p| *p.1) {
                    if let Some(v) = c.victims.get(k).filter(|v| !v.is_empty()) {
                        j["insertReq"] = json!({ "kill": kill, "victim": v });
                    }
                }
            }
            // replay through each victim's eyes
            if cs.fx.cam_victim {
                if let Some(&kill) = c.kill_ticks.last() {
                    let raw = if c.raw_ticks.is_empty() { &c.kill_ticks } else { &c.raw_ticks };
                    let mut order: Vec<(i64, Option<&String>)> = raw.iter().enumerate().map(|(k, t)| (*t, c.victims.get(k))).collect();
                    order.sort_by_key(|o| o.0);
                    let victims: Vec<Value> = order.iter().filter_map(|(t, v)| Some(json!({ "kill": t, "slot": slot_of(v.as_ref()?)? }))).collect();
                    let last = victims.last().and_then(|v| v["slot"].as_u64());
                    j["cine"] = json!({ "kill": kill, "victimSlot": last, "victims": victims, "orbitXml": null, "orbitEnd": null });
                }
            }
            out.push(j);
            src.push(si);
        }
    }
    if out.is_empty() {
        return Err(t!("no clips selected").into());
    }
    if cs.fx.edit_fx && cs.fx.edit_fly {
        room_for_flights(&mut out, &src, cs.merge.on);
    }
    Ok((out, src))
}

    /// Spawn fly-around: from the start of the "reaction" the camera goes third
    /// person, slow, wide and higher, so the player stays in frame while the voice chat reacts.
    /// data is the cine.cjs measurement: { offset, yaw, pts: [[tick, x, y, z], ...] }
pub fn tail_path(data: &Value, from: i64, to: i64, fov: f64) -> Option<String> {
    let pts: Vec<[f64; 4]> = data["pts"]
        .as_array()?
        .iter()
        .filter_map(|p| {
            let a = p.as_array()?;
            Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?, a.get(3)?.as_f64()?])
        })
        .collect();
    if pts.is_empty() || to - from < 64 {
        return None;
    }
    let yaw = data["yaw"].as_f64().unwrap_or(0.0);
    let offset = data["offset"].as_f64().unwrap_or(0.0);
    let (start, end) = (from as f64, (to - 4) as f64);
    let (a0, a1, r0, dr, h0, dh) = (yaw + 180.0, yaw + 60.0, 110.0, 60.0, 30.0, 30.0);
    let pos = |t: f64| -> [f64; 3] {
        if t <= pts[0][0] {
            return [pts[0][1], pts[0][2], pts[0][3]];
        }
        for w in pts.windows(2) {
            if w[1][0] >= t {
                let span = w[1][0] - w[0][0];
                let f = if span == 0.0 { 0.0 } else { (t - w[0][0]) / span };
                return [1, 2, 3].map(|j| w[0][j] + (w[1][j] - w[0][j]) * f);
            }
        }
        let l = pts[pts.len() - 1];
        [l[1], l[2], l[3]]
    };
    let mut body = String::new();
    let mut t = start;
    loop {
        let tick = t.min(end);
        let x = (tick - start) / (end - start);
        let u = x * x * (3.0 - 2.0 * x);
        let [px, py, pz] = pos(tick);
        let tz = pz + 52.0;
        let a = (a0 + (a1 - a0) * u).to_radians();
        let (r, h) = (r0 + dr * u, h0 + dh * u);
        let (cx, cy, cz) = (px + r * a.cos(), py + r * a.sin(), tz + h);
        let yaw = (py - cy).atan2(px - cx).to_degrees();
        let pitch = (cz - tz).atan2(r).to_degrees();
        let time = offset + tick / TICK;
        body += &format!("<p t=\"{time:.5}\" x=\"{cx:.2}\" y=\"{cy:.2}\" z=\"{cz:.2}\" fov=\"{fov}\" rx=\"0\" ry=\"{pitch:.3}\" rz=\"{yaw:.3}\"/>\n");
        if tick >= end {
            break;
        }
        t += STEP;
    }
    Some(format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<campath>\n<points>\n{body}</points>\n</campath>\n"))
}

/// Launch timestamp: "2026-12-09_15-40-12" (temp folder name and clip prefix)
pub fn stamp() -> String {
    #[cfg(windows)]
    unsafe {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        return format!("{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
    #[allow(unreachable_code)]
    "render".into()
}

/// Picture of a Steam profile. The render doesn't wait for it long
fn avatar(steamid: &str) -> Option<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let id = steamid.to_string();
    std::thread::spawn(move || tx.send(crate::steam_web::profile(&id).ok().and_then(|p| crate::steam_web::image_bytes(&p.avatar))));
    rx.recv_timeout(std::time::Duration::from_secs(8)).ok().flatten()
}

impl Input {
    fn ultra(&self) -> bool {
        self.clip.fx.rtx && self.clip.fx.ultra
    }

    /// The picture is lit anew after the recording
    fn light(&self) -> bool {
        self.clip.fx.light && !self.ultra() && !self.clip.fx.potato
    }

    /// Job for render.rs (JSON)
    fn job(&self, demo: &str, hlae: &str, stamp: &str, clips: Vec<Value>) -> Value {
        let cs = &self.clip;
        let fx = &cs.fx;
        let r = cs.res();
        let (_, crf) = crate::clip::bitrate(r.0);
        let crf = if self.ultra() { crf.saturating_sub(2).max(12) } else { crf };
        let (vi, vh) = self.sources.first().map_or((0, 0), |s| s.voice(&cs.voice));
        let px = fx.pixel_parts();
        // the user's own track goes instead of the Pixel world one
        let music = (fx.pixel && fx.pixel_track > 0 && cs.music.is_none()).then(|| {
            json!({
                "path": crate::rec::pixel::music_file(fx.pixel_track), "offset": 0.0, "flow": true,
                "musicVol": crate::rec::pixel::MUSIC_VOL, "gameVol": 1.0,
            })
        });
        json!({
            "demo": demo, "hlae": hlae, "cs2": self.cs2, "out": self.out,
            "clips": clips,
            "fps": cs.fps, "blur": cs.blur, "blurSamples": cs.blur_samples, "blurShort": cs.blur_short, "blurLen": cs.blur_len,
            "fov": cs.fov, "width": r.3, "height": r.4, "crf": crf,
            "vmFov": cs.vm.fov, "vmX": cs.vm.x, "vmY": cs.vm.y, "vmZ": cs.vm.z,
            "voiceIndices": vi, "voiceIndicesHigh": vh,
            "replayVoice": fx.replay_voice, "replayMark": fx.replay_mark,
            "gpuEncoder": if cs.use_gpu { self.gpu.clone() } else { None },
            "slowmo": fx.slowmo, "damage": fx.damage, "xray": fx.xray, "hideDemoUi": fx.hide_demo_ui, "potato": fx.potato,
            "hud": fx.hud_mode(), "voiceHud": fx.voice_hud, "keys": fx.keys, "nick": self.nicks().is_some(),
            "pixel": { "weapons": px.weapons, "hud": px.hud, "sounds": px.sounds, "actors": px.actors },
            "stamp": stamp, "music": music, "reuseLast": cfg!(test) && std::env::var("CLIPFORGE_TEST_REUSE").is_ok(),
            "killFlash": fx.kill_flash, "flashColor": fx.flash_color, "hsZoom": fx.hs_zoom,
            "editFx": fx.edit_fx,
            "editParts": { "hit": fx.edit_hit, "bars": fx.edit_bars, "color": fx.edit_color },
            "startKey": self.start_key,
            "stretch": cs.stretch && cs.aspect == "4:3",
            "merge": cs.merge.on, "keepParts": cs.merge.keep, "phone": cs.phone,
            "partsDir": null,
            "reshade": self.ultra(), "ultra": self.ultra(), "rain": self.light() && fx.rain,
        })
    }

    /// Which clips have the name in them. In a HUD of its own row it's always there, elsewhere it comes up when the player
    /// changes: moments of one player in a row, and all the pieces of a moment, have it once per file
    fn named(&self, clips: &[Value], src: &[usize], place: Place) -> Vec<bool> {
        let player = |i: usize| &self.sources[src[i]].player;
        let joined = |i: usize| self.clip.merge.on || (!clips[i]["group"].is_null() && clips[i]["group"] == clips[i - 1]["group"]);
        (0..clips.len()).map(|i| place == Place::Row || i == 0 || !joined(i) || player(i) != player(i - 1)).collect()
    }

    /// Where the names of the players go. None: there's no need for them, one player or a HUD that has them
    fn nicks(&self) -> Option<Place> {
        let fx = &self.clip.fx;
        let players: BTreeSet<&str> = self.sources.iter().filter(|s| !s.clips.is_empty()).map(|s| s.player.as_str()).collect();
        if !fx.nick || fx.hud_has_name() || players.len() < 2 {
            return None;
        }
        Some(match fx.hud_mode() {
            "match" => Place::Row,
            "killfeed" => Place::Flash,
            "game" => Place::Top(crate::rec::pixel::hud_box()),
            // the pixel HUD puts the game's one in its own place (pixel.rs, HUD_CMDS)
            _ => Place::Top(HudBox { edge: 0.94, scale: 1.0 }),
        })
    }

    /// What from the selection doesn't make it into the recording yet (those effects have no renderer here yet)
    pub fn missing(_cs: &ClipSettings) -> Vec<&'static str> {
        Vec::new()
    }
}

/// Pre-render problem: error blocks the render, warn asks first
#[derive(Debug, Clone)]
pub struct Issue {
    pub error: bool,
    pub text: String,
}

fn fill(t: &str, args: &[Value]) -> String {
    let mut s = t.to_string();
    for (i, a) in args.iter().enumerate() {
        s = s.replace(&format!("{{{i}}}"), a.as_str().unwrap_or_default());
    }
    s
}

/// System check (preflight.rs): disk space, paths, driver, battery
pub fn check(inp: &Input) -> Result<Vec<Issue>, String> {
    let (clips, _) = clips(inp)?;
    let cs = &inp.clip;
    let r = cs.res();
    let ultra = inp.ultra();
    let rec_fps = cs.fps * cs.rec_mult();
    let mult = if cs.fx.cam_victim { 1.6 } else { 1.0 };
    // lyrics in the map and the new light: the picture without the interface and the depth are recorded too
    let mult = if inp.light() || cs.fx.edit_fx && cs.fx.edit_words && cs.music.is_some() { mult * 2.4 } else { mult };
    let len = |c: &Value| (c["end"].as_f64().unwrap_or(0.0) - c["start"].as_f64().unwrap_or(0.0)) / TICK;
    let secs: f64 = clips.iter().map(len).sum::<f64>() * mult;
    let max_clip = clips.iter().map(len).fold(0.0, f64::max) * mult;
    let plan = json!({
        "out": inp.out, "cs2": inp.cs2, "hlae": inp.hlae, "demo": inp.sources.first().map(|s| s.demo.clone()).unwrap_or_default(),
        "width": if ultra { r.3 * 2 } else { r.3 }, "height": if ultra { r.4 * 2 } else { r.4 },
        "ultra": ultra, "recFps": rec_fps, "seconds": secs, "maxClipSeconds": max_clip,
        "gpu": cs.use_gpu && inp.gpu.is_some(), "skins": cs.fx.dressed() || inp.sources.iter().any(|s| !s.skins.is_empty()),
    });
    let plan = serde_json::from_value(plan).map_err(|e| e.to_string())?;
    let issues = crate::rec::preflight::preflight(plan);
    let v = serde_json::to_value(issues).map_err(|e| e.to_string())?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .map(|i| Issue {
                    error: i["level"] == "error",
                    text: fill(i["text"].as_str().unwrap_or_default(), i["args"].as_array().map(Vec::as_slice).unwrap_or(&[])),
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Finished videos as the picked moments and settings make them now, nothing is started
pub fn videos(inp: &Input) -> Result<Vec<crate::rec::render::Video>, String> {
    let (mut clips, _) = clips(inp)?;
    for c in &mut clips {
        // whether the third-person shot fits is only known at the render, usually it does
        if let Some(kill) = c["insertReq"]["kill"].as_i64() {
            c["inserts"] = json!([{ "kill": kill, "from": kill - crate::cinecam::BEFORE, "to": kill + crate::cinecam::AFTER, "xml": "" }]);
        }
    }
    let demo = inp.sources.first().map(|s| s.demo.clone()).unwrap_or_default();
    let job = serde_json::from_value(inp.job(&demo, &inp.hlae, "", clips)).map_err(|e| t!("render job: {e}", e))?;
    Ok(crate::rec::render::videos(&job))
}

pub fn cs2_running() -> bool {
    crate::rec::render::process_running("cs2.exe")
}

/// Prepare and start: HLAE for the current CS2, ffmpeg, ReShade, close CS2, repaint the demo, start
/// recording. Returns once recording is running; after that render.rs reports progress through sink.
/// stage is what's going on right now (for the status line).
pub fn start(inp: Input, sink: Sink, stage: &dyn Fn(String), stop: &AtomicBool) -> Result<(), String> {
    let stopped = || if stop.load(Ordering::SeqCst) { Err(t!("render stopped").to_string()) } else { Ok(()) };
    let (mut clips, src) = clips(&inp)?;
    {
        use crate::rec::steps::{Parts, Plan, joins};
        let secs = clips.iter().map(|c| (c["end"].as_f64().unwrap_or(0.0) - c["start"].as_f64().unwrap_or(0.0)).max(0.0) / TICK).collect();
        let groups: Vec<Option<u32>> = clips.iter().map(|c| c["group"].as_u64().map(|g| g as u32)).collect();
        let parts = Parts { reuse: false, light: inp.light(), join: joins(&groups, inp.clip.merge.on), music: inp.clip.music.is_some(), phone: inp.clip.phone };
        sink(crate::rec::host::Ev::Plan(Plan::new(secs, parts)));
    }
    stage(t!("checking HLAE...").into());
    let hlae = crate::rec::hlae::ensure_hlae(sink.clone(), inp.hlae.clone()).unwrap_or_else(|_| inp.hlae.clone());
    stopped()?;
    stage("ffmpeg...".into());
    crate::rec::ffmpeg::ensure_ffmpeg(sink.clone(), hlae.clone())?;
    stopped()?;
    // before the game starts: without the track there's no point in recording for it
    let track = match &inp.clip.music {
        None => Value::Null,
        Some(t) => {
            stage(t!("getting the track...").into());
            let ff = crate::ffmpeg::find(&hlae).unwrap_or_default();
            let a = crate::music::load::audio(t, &ff, &|_| {}, stop)
                .map_err(|e| t!("The track \"{name}\" isn't ready: {why} Or remove it in the Sound step.", name = t.title, why = e.text()))?;
            let mut lines: Vec<(f64, String)> = Vec::new();
            if inp.clip.fx.edit_fx && inp.clip.fx.edit_words {
                stage(t!("getting the lyrics...").into());
                match crate::music::lyrics::find(t, a.secs, &|| !stop.load(Ordering::SeqCst)) {
                    Ok(crate::music::lyrics::Found::Yes(l)) => lines = l.lines.into_iter().map(|l| (l.at, l.text)).collect(),
                    _ => {
                        stopped()?;
                        let _ = crate::rec::host::emit(&sink, "render-warning", t!("There are no synced lyrics for \"{name}\", so the video comes without them", name = t.title));
                    }
                }
            }
            json!({ "path": a.path, "volume": inp.clip.music_vol, "lines": lines })
        }
    };
    stopped()?;
    if inp.ultra() {
        stage(t!("preparing ReShade...").into());
        crate::rec::reshade::ensure_reshade(sink.clone())?;
        stopped()?;
    }
    stage(t!("closing CS2...").into());
    crate::rec::render::close_cs2()?;
    if inp.clip.fx.pixel {
        // the job below takes the music from there
        crate::rec::terraria::unpack();
    }
    // the new light: the map, its sun and what burns and shoots in the demos
    let (mut lights, mut light_of) = (Vec::new(), vec![Value::Null; clips.len()]);
    if inp.light() {
        let mut known: Vec<&str> = Vec::new();
        for (si, so) in inp.sources.iter().enumerate() {
            stopped()?;
            if !src.contains(&si) || known.contains(&so.demo.as_str()) {
                continue;
            }
            known.push(&so.demo);
            stage(t!("preparing the light...").into());
            match crate::rec::light::scene(&inp.cs2, &so.demo, &|st| stage(st.to_string())) {
                Ok(s) => {
                    for (l, _) in light_of.iter_mut().zip(&src).filter(|(_, k)| inp.sources[**k].demo == so.demo) {
                        *l = json!(lights.len());
                    }
                    lights.push(s);
                }
                Err(e) => {
                    let _ = crate::rec::host::emit(&sink, "render-warning", t!("No new light for the clips of this map, they come as in the game: {e}", e));
                }
            }
        }
    }
    let stamp = stamp();
    let work = PathBuf::from(&inp.out).join(".clipforge_tmp").join(&stamp);
    let (n, src) = (clips.len(), &src);
    let mine = move |si: usize| (0..n).filter(move |&i| src[i] == si);
    let range = |c: &Value| [c["start"].as_i64().unwrap_or(0), c["end"].as_i64().unwrap_or(0)];

    // spawn fly-around: the player's position during the "reaction" comes from their demo
    let tails: Vec<usize> = (0..clips.len()).filter(|&i| clips[i]["tail"].is_object()).collect();
    if !tails.is_empty() {
        stage(t!("spawn fly-around...").into());
        for (si, so) in inp.sources.iter().enumerate() {
            let idx: Vec<usize> = tails.iter().copied().filter(|&i| src[i] == si).collect();
            if idx.is_empty() {
                continue;
            }
            stopped()?;
            let froms: Vec<i64> = idx.iter().map(|&i| clips[i]["tail"]["from"].as_i64().unwrap_or(0)).collect();
                // without the measurement the "reaction" stays first person; the recording still works
            let Ok(raw) = crate::rec::render::parse_cine(so.demo.clone(), so.player.clone(), serde_json::to_string(&froms).unwrap_or_default()) else { continue };
            let data: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
            for (k, &i) in idx.iter().enumerate() {
                let (from, to) = (clips[i]["tail"]["from"].as_i64().unwrap_or(0), clips[i]["tail"]["to"].as_i64().unwrap_or(0));
                if let Some(xml) = data.get(k).and_then(|d| tail_path(d, from, to, inp.clip.fov as f64)) {
                    clips[i]["tail"]["xml"] = json!(xml);
                }
            }
        }
    }

    let mut meshes: std::collections::HashMap<String, Option<crate::scene3d::MapMesh>> = std::collections::HashMap::new();
    // the flight into the player's head; without a way for it the clip starts where it would without one
    for i in (0..clips.len()).filter(|&i| clips[i]["flyReq"].is_object()).collect::<Vec<_>>() {
        stopped()?;
        stage(t!("camera flight...").into());
        let so = &inp.sources[src[i]];
        let (from, to) = (range(&clips[i])[0], clips[i]["flyReq"]["to"].as_i64().unwrap_or(0));
        let path = (|| {
            let map = crate::archive::demo_map(std::path::Path::new(&so.demo));
            let mesh = meshes.entry(map.clone()).or_insert_with(|| {
                let file = crate::scene3d::map_file(&inp.cs2, &map, &|st| stage(st.to_string())).ok()?;
                crate::scene3d::load_map(&file).ok()
            });
            let data = crate::scene3d::players(&so.demo, (from - crate::flyin::TRAIL).max(0), to + 64, &so.player).ok()?;
            let (lo, hi) = crate::flyin::bounds(&data, &so.player)?;
            let area = crate::cinecam::Area::new(mesh.as_ref()?, lo, hi);
            crate::flyin::plan(&data, &area, &so.player, from, to, inp.clip.fov as f64)
        })();
        match path {
            Some((xml, start)) => {
                clips[i]["start"] = json!(start);
                clips[i]["fly"] = json!({ "to": to, "xml": xml });
            }
            None => clips[i]["start"] = clips[i]["flyReq"]["start"].clone(),
        }
    }

    // edit pack inserts: a camera next to the players at the last kill, checked against the map geometry.
    // Without the map (not exported yet and the export failed) or a fitting shot the clip just has no insert.
    let reqs: Vec<usize> = (0..clips.len()).filter(|&i| clips[i]["insertReq"].is_object()).collect();
    if !reqs.is_empty() {
        for (n_ins, &i) in reqs.iter().enumerate() {
            stopped()?;
            stage(t!("third-person shots {i}/{n}...", i = n_ins + 1, n = reqs.len()));
            let so = &inp.sources[src[i]];
            let map = crate::archive::demo_map(std::path::Path::new(&so.demo));
            let mesh = meshes.entry(map.clone()).or_insert_with(|| {
                let file = crate::scene3d::map_file(&inp.cs2, &map, &|st| stage(st.to_string())).ok()?;
                crate::scene3d::load_map(&file).ok()
            });
            let Some(mesh) = mesh.as_ref() else { continue };
            let kill = clips[i]["insertReq"]["kill"].as_i64().unwrap_or(0);
            let victim = clips[i]["insertReq"]["victim"].as_str().unwrap_or("").to_string();
            let Ok(data) = crate::scene3d::players(&so.demo, kill - 128, kill + 128, &so.player) else { continue };
            let Some((lo, hi)) = crate::cinecam::bounds(&data, &[&so.player, &victim], kill) else { continue };
            let area = crate::cinecam::Area::new(mesh, lo, hi);
            if let Some((xml, _)) = crate::cinecam::plan(&data, &area, kill, &so.player, &victim, n_ins) {
                let (from, to) = (kill - crate::cinecam::BEFORE, kill + crate::cinecam::AFTER);
                clips[i]["inserts"] = json!([{ "kill": kill, "from": from, "to": to, "xml": xml }]);
            }
        }
    }

    // skins: a demo plays from one repainted copy with the skins of all its players, the original stays untouched
    let multi = clips.iter().any(|c| c["demo"].is_string());
    let mut demo = inp.sources.first().map(|s| s.demo.clone()).unwrap_or_default();
    // clips of the match's last round: the copy of the demo comes without the end of match screen (skins.rs)
    let last_round = |si: usize| inp.sources[si].clips.iter().any(|c| c.steamid == inp.sources[si].player && c.next_start.is_none());
    let mut copies: Vec<Vec<usize>> = Vec::new();
    // other models: one pass over the demo dresses everybody, so the first player of a demo is enough
    let mode = inp.clip.fx.actors_who.as_str();
    let first = |si: usize| src.contains(&si) && !(0..si).any(|k| src.contains(&k) && inp.sources[k].demo == inp.sources[si].demo);
    let dresses = |si: usize| inp.clip.fx.dressed() && first(si);
    for si in (0..inp.sources.len()).filter(|&si| !inp.sources[si].skins.is_empty() || last_round(si) || dresses(si)) {
        match copies.iter_mut().find(|c| inp.sources[c[0]].demo == inp.sources[si].demo) {
            Some(c) => c.push(si),
            None => copies.push(vec![si]),
        }
    }
    let (passes, mut pass) = (copies.iter().map(Vec::len).sum::<usize>(), 0);
    for (k, players) in copies.iter().enumerate() {
        let original = &inp.sources[players[0]].demo;
        let here: Vec<usize> = (0..clips.len()).filter(|&i| &inp.sources[src[i]].demo == original).collect();
        let no_end = players.iter().any(|&si| last_round(si));
        // replays of a clip that ends its round start right from the round's end
        let seeks: Vec<u32> = here.iter().map(|&i| &clips[i]).filter(|c| c["endsRound"] == true)
            .filter_map(|c| c["cine"]["victims"][0]["kill"].as_u64()).map(|k| k as u32 - crate::rec::render::REPLAY_LEAD).collect();
        let dst = work.join(if multi { format!("skins_{k}.dem") } else { "skins.dem".into() }).to_string_lossy().into_owned();
        // one player at a time, each on top of the copy made for the one before
        let (mut from, mut over) = (original.clone(), None);
        for (n, &si) in players.iter().enumerate() {
            stopped()?;
            let so = &inp.sources[si];
            pass += 1;
            stage(if so.skins.is_empty() { t!("preparing demo...").into() } else if passes > 1 { t!("repainting demo {k}/{n}...", k = pass, n = passes) } else { t!("repainting demo...").into() });
            let to = if n + 1 == players.len() { dst.clone() } else { format!("{dst}.{n}") };
            let ranges = mine(si).map(|i| range(&clips[i])).map(|r| (r[0].max(0) as u32, r[1].max(0) as u32)).collect();
            let plan = (!so.skins.is_empty()).then(|| so.skins.plan());
            let dress = if dresses(si) {
                let here = inp.sources.iter().enumerate().filter(|(k, s)| src.contains(k) && &s.demo == original);
                let who = crate::rec::actors::pick(mode, here.map(|(_, s)| (s.player.as_str(), s.roster.as_slice())));
                Some(crate::rec::actors::dress(&inp.cs2, &who, &inp.clip.fx.actors_look)?)
            } else {
                None
            };
            let r = crate::skins::rewrite_demo(from.clone(), to.clone(), crate::skins::Rewrite {
                steamid: so.player.clone(), ranges, plan, no_end, seeks: seeks.clone(), original: Some(original.clone()), over, dress, ..Default::default()
            });
            if n > 0 {
                let _ = std::fs::remove_file(&from);
            }
            let r = r?;
            for i in mine(si).collect::<Vec<_>>() {
                cut_at_leaving(&mut clips[i], r.over, r.left);
            }
            (from, over) = (to, r.over);
        }
        if multi {
            for i in here {
                clips[i]["demo"] = json!(dst);
            }
        } else {
            demo = dst;
        }
    }
    if multi {
        demo = clips[0]["demo"].as_str().unwrap_or(&demo).to_string();
    }
    stopped()?;

    // ClipForge HUD and keys: frames for every clip in hud_N next to the recording
    let panels = inp.clip.fx.hud_mode() == "match";
    let nicks = inp.nicks();
    if panels || inp.clip.fx.keys || nicks.is_some() {
        stage(t!("preparing HUD...").into());
        let mode = [panels.then_some("hud"), inp.clip.fx.keys.then_some("keys")].into_iter().flatten().collect::<Vec<_>>().join(",");
        let mut states = vec![Value::Null; clips.len()];
        for (si, so) in inp.sources.iter().enumerate() {
            let idx: Vec<usize> = mine(si).collect();
            if idx.is_empty() || mode.is_empty() {
                continue;
            }
            let ranges: Vec<[i64; 2]> = idx.iter().map(|&i| range(&clips[i])).collect();
            let raw = crate::rec::render::parse_hud(so.demo.clone(), so.player.clone(), serde_json::to_string(&ranges).unwrap_or_default(), Some(mode.clone()))?;
            let got: Vec<Value> = serde_json::from_str(&raw).map_err(|e| format!("HUD: {e}"))?;
            for (k, i) in idx.into_iter().enumerate() {
                states[i] = got.get(k).cloned().unwrap_or(Value::Null);
            }
        }
        // without the internet the name goes alone
        let mut avatars: std::collections::HashMap<&str, Option<Vec<u8>>> = std::collections::HashMap::new();
        if nicks.is_some() {
            for so in &inp.sources {
                stopped()?;
                avatars.entry(so.player.as_str()).or_insert_with(|| avatar(&so.player));
            }
        }
        let r = inp.clip.res();
        let named = nicks.map_or(vec![], |p| inp.named(&clips, &src, p));
        for (i, c) in clips.iter().enumerate() {
            stopped()?;
            let nicks = nicks.filter(|_| named[i]);
            if !panels && !inp.clip.fx.keys && nicks.is_none() {
                continue; // nothing to draw
            }
            stage(t!("preparing HUD: clip {i} of {n}", i = i + 1, n = clips.len()));
            let [s, e] = range(c);
            let end = (e - s) as f64 / TICK;
            let nick = nicks.map(|place| {
                let so = &inp.sources[src[i]];
                let from = c["fly"]["to"].as_i64().map_or(0.0, |t| (t - s).max(0) as f64 / TICK);
                Nick::new(so.name(), avatars.get(so.player.as_str()).and_then(|a| a.as_deref()), place, from)
            });
            crate::hud::render_frames(&states[i], s, r.3, r.4, &work.join(format!("hud_{i}")), Some(end), panels, nick.as_ref(), &|| stop.load(Ordering::SeqCst))?;
        }
    }
    stage(String::new());
    let mut job = inp.job(&demo, &hlae, &stamp, clips);
    job["track"] = track;
    job["lights"] = serde_json::to_value(&lights).unwrap_or_default();
    job["lightOf"] = json!(light_of);
    let job = serde_json::from_value(job).map_err(|e| t!("render job: {e}", e))?;
    crate::rec::render::start_render(sink, job)
}

pub fn cancel() {
    crate::rec::render::cancel_render();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records in CS2: CLIPFORGE_TEST_DEMO=<.dem> CLIPFORGE_TEST_OUT=<folder> CLIPFORGE_TEST_HUD=game,match,...
    /// CLIPFORGE_TEST_PICK=<steamid>:<round>,... in the order of the video; without it lists the moments.
    /// CLIPFORGE_TEST_BLUR=<strength>, CLIPFORGE_TEST_REPLAY=1: with the replay from the victim's eyes,
    /// CLIPFORGE_TEST_PHONE=1: with the light copy, CLIPFORGE_TEST_SKINS=1: with the skins picked in the app, CLIPFORGE_TEST_VOICE=team, CLIPFORGE_TEST_ACTORS=enemies:fat,
    /// CLIPFORGE_TEST_REUSE=1: builds the video again out of the last recording, without the game
    #[test]
    #[ignore]
    fn records_with_every_hud() {
        let var = |k: &str| std::env::var(k).unwrap();
        let (demo, out) = (var("CLIPFORGE_TEST_DEMO"), var("CLIPFORGE_TEST_OUT"));
        let p = crate::demo::parse(&demo, 1.5, 2.0).unwrap();
        if std::env::var("CLIPFORGE_TEST_PICK").is_err() {
            p.clips.iter().for_each(|c| println!("{} {} R{} {}K {} s", c.steamid, c.name, c.round, c.kills, (c.end - c.start) as f64 / TICK));
            return;
        }
        let pick: Vec<(String, u32)> = var("CLIPFORGE_TEST_PICK").split(',').map(|x| x.split_once(':').unwrap()).map(|(a, b)| (a.to_string(), b.parse().unwrap())).collect();
        let paths = crate::settings::load().paths;
        for hud in var("CLIPFORGE_TEST_HUD").split(',') {
            let mut clip = ClipSettings { aspect: "16:9".into(), res_id: "1920x1080".into(), fps: 60, blur: false, voice: "none".into(), ..Default::default() };
            clip.fx.hud = hud.into();
            clip.fx.cam_victim = std::env::var("CLIPFORGE_TEST_REPLAY").is_ok();
            clip.fx.voice_tail = false;
            if let Some((who, look)) = std::env::var("CLIPFORGE_TEST_ACTORS").ok().as_deref().and_then(|a| a.split_once(':')) {
                (clip.fx.actors_who, clip.fx.actors_look) = (who.into(), look.into());
            }
            clip.fx.voice_hud = std::env::var("CLIPFORGE_TEST_NO_PLATES").is_err();
            (clip.fx.light, clip.fx.rain) = (std::env::var("CLIPFORGE_TEST_LIGHT").is_ok(), false);
            clip.voice = std::env::var("CLIPFORGE_TEST_VOICE").unwrap_or(clip.voice);
            clip.merge.on = true;
            clip.phone = std::env::var("CLIPFORGE_TEST_PHONE").is_ok();
            if let Ok(len) = std::env::var("CLIPFORGE_TEST_BLUR") {
                (clip.blur, clip.blur_samples, clip.blur_len) = (true, 6, len.parse().unwrap());
            }
            let mut sources: Vec<Source> = Vec::new();
            for (id, _) in &pick {
                if !sources.iter().any(|s| &s.player == id) {
                    let rounds = pick.iter().filter(|x| &x.0 == id).map(|x| x.1).collect();
                    let skins = if std::env::var("CLIPFORGE_TEST_SKINS").is_ok() { crate::skincat::choice(&demo, id) } else { Choice::default() };
                    sources.push(Source::of(&p, id, &rounds, skins).unwrap());
                }
            }
            let order = pick.iter().map(|(id, r)| (demo.clone(), id.clone(), *r)).collect();
            let inp = Input { sources, order, clip, hlae: paths.hlae.clone(), cs2: paths.cs2.clone(), out: format!("{out}/{hud}"), start_key: "f10".into(), gpu: None };
            std::fs::create_dir_all(&inp.out).unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let sink: Sink = std::sync::Arc::new(move |e| drop(tx.send(format!("{e:?}"))));
            let t = std::time::Instant::now();
            start(inp, sink, &|s| println!("{hud}: {s}"), &AtomicBool::new(false)).unwrap();
            // nobody is there to press the key: the file that arms it starts the recording right away
            let arm = PathBuf::from(&paths.cs2).ancestors().nth(3).unwrap().join("csgo/cfg/clipforge_arm.cfg");
            if std::env::var("CLIPFORGE_TEST_REUSE").is_err() {
                std::fs::write(&arm, std::fs::read_to_string(&arm).unwrap() + "exec clipforge_run\n").unwrap();
            }
            loop {
                let e = rx.recv_timeout(std::time::Duration::from_secs(300)).expect("the render went silent");
                if !e.starts_with("Progress") && !e.starts_with("Overlay") {
                    println!("{hud} {:.0}s {e}", t.elapsed().as_secs_f32());
                }
                if e.starts_with("Done") {
                    break;
                }
                assert!(!e.starts_with("Error"), "{e}");
            }
        }
    }

    #[test]
    fn clip_ends_before_the_player_leaves() {
        let clip = |over, left| {
            let mut c = json!({ "start": 1000, "end": 1448 });
            cut_at_leaving(&mut c, over, left);
            (c["end"].as_i64().unwrap(), c["over"].as_i64())
        };
        assert_eq!(clip(Some(1320), Some(1438)), (1430, Some(1320)));
        assert_eq!(clip(Some(1320), None), (1448, Some(1320)));
        assert_eq!(clip(Some(1320), Some(9000)), (1448, Some(1320)));
        assert_eq!(clip(Some(1320), Some(1321)), (1328, Some(1320)));
        // the match ended after the clip, or this isn't the last round
        assert_eq!(clip(Some(5000), Some(5100)), (1448, None));
        assert_eq!(clip(None, None), (1448, None));
    }

    #[test]
    fn job_parses_in_render() {
        use crate::demo::{Hurt, Member, Player};
        let mut cs = ClipSettings::default();
        cs.voice = "team".into();
        cs.fx.voice_tail = true;
        cs.fx.hud = "match".into();
        cs.fx.pixel = true;
        let c = Clip {
            steamid: "76561198000000001".into(),
            name: "me".into(),
            round: 3,
            kills: 2,
            start: 64 * 100,
            end: 64 * 140,
            kill_ticks: vec![64 * 102, 64 * 135],
            victims: vec!["2".into(), "3".into()],
            ends_round: true,
            respawn: Some(64 * 160),
            next_start: Some(64 * 175),
            ..Clip::default()
        };
        let parsed = Parsed {
            path: "x.dem".into(),
            players: vec![Player { id: c.steamid.clone(), slot: Some(4), ..Player::default() }],
            roster: vec![
                Member { id: c.steamid.clone(), team: 2, slot: 4, ..Member::default() },
                Member { id: "2".into(), team: 3, slot: 6, ..Member::default() },
                Member { id: "3".into(), team: 3, slot: 7, ..Member::default() },
            ],
            hurts: vec![Hurt { steamid: c.steamid.clone(), victim: "2".into(), tick: 64 * 101, dmg: 27, head: false }],
            clips: vec![c],
            ..Parsed::default()
        };
        let src = Source::of(&parsed, "76561198000000001", &[3].into(), Choice::default()).unwrap();
        let inp = Input {
            sources: vec![src],
            order: vec![],
            clip: cs,
            hlae: "h".into(),
            cs2: "c".into(),
            out: "o".into(),
            start_key: "f10".into(),
            gpu: Some("h264_amf".into()),
        };
        let (cl, _) = clips(&inp).unwrap();
        // gaps between kills are cut: two pieces of one group
        assert_eq!(cl.len(), 2);
        assert_eq!(cl[0]["hits"].as_array().unwrap().len(), 1);
        assert_eq!(cl[1]["cine"]["victimSlot"], 7);
        assert!(cl[1]["tail"].is_object() && cl[0]["tail"].is_null());
        assert_eq!(inp.sources[0].voice("team"), (1 << 3, 0));
        let j = inp.job("x.dem", "h", "s", cl);
        // the pixel HUD needs the game's full one under it
        assert_eq!((&j["hud"], &j["pixel"]["hud"]), (&json!("full"), &json!(true)));
        let _: crate::rec::render::Job = serde_json::from_value(j).expect("render.rs reads the job");
    }

    #[test]
    fn reel_two_demos() {
        use crate::demo::Member;
        let c = |sid: &str, round| Clip { steamid: sid.into(), round, start: 6400, end: 7000, kill_ticks: vec![6500], victims: vec!["v".into()], ..Clip::default() };
        let roster = |sid: &str, slot| vec![Member { id: sid.into(), team: 2, slot, ..Member::default() }, Member { id: "v".into(), team: 3, slot: 9, ..Member::default() }];
        let e = |demo: &str, sid: &str, slot, round| crate::reel::Entry { demo: demo.into(), slot, roster: roster(sid, slot), clip: c(sid, round), ..Default::default() };
        let list = vec![e("a.dem", "1", 2, 5), e("b.dem", "2", 3, 1), e("a.dem", "1", 2, 3)];
        let sources = Source::from_reel(&list);
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].clips.iter().map(|c| c.round).collect::<Vec<_>>(), vec![3, 5]);
        let mut cs = ClipSettings::default();
        cs.voice = "team".into();
        let inp = Input { sources, order: vec![], clip: cs, hlae: "h".into(), cs2: "c".into(), out: "o".into(), start_key: "f10".into(), gpu: None };
        let (cl, src) = clips(&inp).unwrap();
        assert_eq!(src, vec![0, 0, 1]);
        assert_eq!(cl[2]["demo"], "b.dem");
        assert_eq!(cl[2]["slot"], 3);
        assert_eq!(cl[2]["voice"], json!([1 << 2, 0]));
        let _: crate::rec::render::Job = serde_json::from_value(inp.job("a.dem", "h", "s", cl)).expect("render.rs reads the job");
    }

    #[test]
    fn two_players_of_one_demo_go_in_the_order_of_the_match() {
        use crate::demo::Player;
        let roster = vec![Member { id: "1".into(), team: 2, slot: 2, ..Member::default() }, Member { id: "2".into(), team: 3, slot: 7, ..Member::default() }];
        let c = |sid: &str, round: u32, start| Clip { steamid: sid.into(), round, start, end: start + 600, kill_ticks: vec![start + 200], ..Clip::default() };
        let parsed = Parsed {
            path: "x.dem".into(),
            players: vec![Player { id: "1".into(), slot: Some(2), ..Player::default() }, Player { id: "2".into(), slot: Some(7), ..Player::default() }],
            roster,
            clips: vec![c("1", 3, 6400), c("1", 12, 64000), c("2", 7, 32000), c("2", 12, 64100)],
            ..Parsed::default()
        };
        let of = |id: &str, r: &[u32]| Source::of(&parsed, id, &r.iter().copied().collect(), Choice::default()).unwrap();
        let mut cs = ClipSettings::default();
        cs.voice = "team".into();
        let mut inp = Input { sources: vec![of("1", &[3, 12]), of("2", &[7, 12])], order: vec![], clip: cs, hlae: "h".into(), cs2: "c".into(), out: "o".into(), start_key: "f10".into(), gpu: None };
        let (cl, src) = clips(&inp).unwrap();
        assert_eq!(src, vec![0, 1, 0, 1]);
        assert_eq!(cl.iter().map(|c| (c["round"].as_u64().unwrap(), c["slot"].as_u64().unwrap())).collect::<Vec<_>>(), vec![(3, 2), (7, 7), (12, 2), (12, 7)]);
        // one demo, so the game doesn't open it again, but everyone hears their own team
        assert!(cl.iter().all(|c| c["demo"].is_null()));
        assert_eq!((&cl[0]["voice"], &cl[1]["voice"]), (&json!([1 << 1, 0]), &json!([1 << 6, 0])));
        // an order of your own; what isn't in it goes after
        inp.order = [("2", 12), ("1", 3), ("1", 12)].map(|(id, r)| ("x.dem".to_string(), id.to_string(), r)).to_vec();
        let (cl, src) = clips(&inp).unwrap();
        assert_eq!(src, vec![1, 0, 0, 1]);
        assert_eq!(cl.iter().map(|c| c["round"].as_u64().unwrap()).collect::<Vec<_>>(), vec![12, 3, 12, 7]);
        // names are shown for several players, in a HUD that doesn't have them
        let place = |inp: &mut Input, hud: &str| {
            inp.clip.fx.hud = hud.into();
            inp.nicks()
        };
        assert_eq!((place(&mut inp, "full"), place(&mut inp, "match"), place(&mut inp, "killfeed")), (None, Some(Place::Row), Some(Place::Flash)));
        assert!(matches!(place(&mut inp, "game"), Some(Place::Top(_))));
        // the name comes up once for clips of one player in a row
        let named = |inp: &Input, src: &[usize], groups: &[Option<u32>], place| inp.named(&groups.iter().map(|g| json!({ "group": g })).collect::<Vec<_>>(), src, place);
        let (order, pieces) = ([1, 0, 0, 0, 1], [None, Some(1), Some(1), Some(2), None]);
        inp.clip.merge.on = true;
        assert_eq!(named(&inp, &order, &pieces, Place::Flash), [true, true, false, false, true]);
        assert_eq!(named(&inp, &order, &pieces, Place::Row), [true; 5]);
        // every moment is a file of its own
        inp.clip.merge.on = false;
        assert_eq!(named(&inp, &order, &pieces, Place::Flash), [true, true, false, true, true]);
        inp.clip.fx.nick = false;
        assert_eq!(inp.nicks(), None);
        inp.clip.fx.nick = true;
        let one = inp.sources.pop();
        assert_eq!(inp.nicks(), None);
        inp.sources.extend(one);
        inp.sources.pop();
        assert!(clips(&inp).unwrap().0[0]["voice"].is_null());
    }

    #[test]
    fn tail_orbits_player() {
        let d = json!({ "offset": 10.0, "yaw": 90.0, "pts": [[0, 0.0, 0.0, 0.0], [640, 64.0, 0.0, 0.0]] });
        let xml = tail_path(&d, 0, 320, 90.0).unwrap();
        assert!(xml.starts_with("<?xml") && xml.contains("<campath>"));
        // the first point is behind the player (yaw+180), time shifted by offset
        assert!(xml.contains(r#"<p t="10.00000" x="-0.00" y="-110.00""#), "{xml}");
        assert!(tail_path(&d, 0, 40, 90.0).is_none());
    }

    #[test]
    fn gaps_split_far_kills() {
        let c = Clip { start: 0, end: 64 * 40, kill_ticks: vec![64 * 2, 64 * 30], victims: vec!["a".into(), "b".into()], ..Clip::default() };
        let parts = split_gaps(&c, 0);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].c.end, 64 * 5);
        assert_eq!(parts[1].c.start, 64 * 25);
        assert_eq!(parts[1].c.victims, vec!["b".to_string()]);
        // the size of the video is counted by what's left of the moment
        let mut cs = ClipSettings { cut_gaps: true, trim: true, pad: crate::clip::Pad { before: 1.5, after: 2.0 }, ..ClipSettings::default() };
        cs.fx.cam_victim = false;
        assert_eq!(seconds(&c, &cs), 20.0);
        cs.cut_gaps = false;
        assert_eq!(seconds(&c, &cs), 40.0);
    }
}
