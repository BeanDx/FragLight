use serde::{Deserialize, Serialize};
use super::host::Ev;
use super::steps::StepId;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    pub account_id: u64,
    pub name: String,
    pub round: u32,
    pub start: u32,
    pub end: u32,
    // Player slot in the demo (1–10). CS2 switches the spectator with "spec_player <n>" by this
    // number; doing it by nick is unreliable (non-ASCII, special characters, duplicates).
    pub slot: u8,
    // kill ticks inside the clip, slow-motion happens around them
    #[serde(default)]
    pub kill_ticks: Vec<u32>,
    // the player's hits inside the clip, for the damage number overlay
    #[serde(default)]
    pub hits: Vec<Hit>,
    // chorus starts in seconds of the clip recording: a smooth slowdown there ("Slow down on chorus")
    #[serde(default)]
    pub drops: Vec<f64>,
    // this clip's own track start ("chorus on the last kill"), otherwise the shared one from MusicJob
    #[serde(default)]
    pub music_start: Option<f64>,
    // cinematic camera on the clip's last frag ("Victim view" and "Fly-around after frag")
    #[serde(default)]
    pub cine: Option<Cine>,
    // headshot kill ticks, for "zoom on headshot"
    #[serde(default)]
    pub hs_ticks: Vec<u32>,
    // the player's gun shots: a track is fitted to them
    #[serde(default)]
    pub shot_ticks: Vec<u32>,
    // the track fades in / out in this clip (in a multi-clip reel only the first/last)
    #[serde(default)]
    pub music_fade_in: Option<bool>,
    #[serde(default)]
    pub music_fade_out: Option<bool>,
    // night look (Night preset): starry sky instead of daylight, night grading, glowing weapon in hand
    #[serde(default)]
    pub night: bool,
    // clean frame without HUD (edit intro, like TikTok edits)
    #[serde(default)]
    pub clean: bool,
    // the clip's demo when the job has several (an edit): the game moves to the next one itself, no restart
    #[serde(default)]
    pub demo: Option<String>,
    // a piece of a moment with the long gap between kills cut out:
    // pieces of one group get merged back into one clip after recording
    #[serde(default)]
    pub group: Option<u32>,
    // the clip's own voice chat [indices, indices_h]: a compilation mixes demos and teammate/enemy
    // slots differ in each; without it the job's shared one is used
    #[serde(default)]
    pub voice: Option<(i64, i64)>,
    // "post-round reaction": after the clip and replays the demo seeks to the next round's respawn
    // (everyone at spawn) and records from..to while the camera circles the player and voice is audible
    #[serde(default)]
    pub tail: Option<Tail>,
    // edit pack: the kill once more from a third-person camera, recorded after everything else and
    // spliced right after the kill in slow motion
    #[serde(default)]
    pub inserts: Vec<Insert>,
    // edit pack: the clip starts with a camera flight that ends in the player's head
    #[serde(default)]
    pub fly: Option<Fly>,
    // the tick the match was over, when it's inside the clip
    #[serde(default)]
    pub over: Option<u32>,
    // small speed changes that put the kills on beats of the track: seconds of the finished clip as it would
    // be without them, and the factor (place_track)
    #[serde(skip)]
    pub speed: Vec<(f64, f64, f64)>,
    // second of the track at the start of the finished clip (place_track)
    #[serde(skip)]
    pub song: f64,
}

#[derive(Deserialize, Clone)]
pub struct Insert {
    pub kill: u32,
    pub from: u32,
    pub to: u32,
    // HLAE camera path (crate::cinecam)
    pub xml: String,
}

#[derive(Deserialize, Clone)]
pub struct Fly {
    // from the start of the clip to this tick
    pub to: u32,
    // HLAE camera path (crate::flyin)
    pub xml: String,
}

#[derive(Deserialize, Clone)]
pub struct Tail {
    pub from: u32,
    pub to: u32,
    // HLAE camera path (circling the player); without it, just the player's eyes
    #[serde(default)]
    pub xml: Option<String>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Cine {
    pub kill: u32,
    // victim slot: before the kill the camera looks through their eyes
    pub victim_slot: Option<u8>,
    // HLAE camera path (XML mirv_campath) for the post-kill fly-around and the tick it ends
    pub orbit_xml: Option<String>,
    pub orbit_end: Option<u32>,
    // replay through each victim's eyes in turn (kill tick and victim slot)
    #[serde(default)]
    pub victims: Vec<Victim>,
}

#[derive(Deserialize, Clone)]
pub struct Victim {
    pub kill: u32,
    pub slot: u8,
}

#[derive(Deserialize, Clone)]
pub struct Hit {
    pub tick: u32,
    pub dmg: u32,
    pub head: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    demo: String,
    hlae: String, // HLAE.exe path
    cs2: String,  // cs2.exe path (game/bin/win64/cs2.exe)
    out: String,
    clips: Vec<Clip>,
    fps: u32,
    blur: bool,
    // subframes per output frame for blur: 3 is fast, more is smoother but records longer
    #[serde(default = "three")]
    blur_samples: u32,
    // 180° "cinema shutter": half the subframes get blended, the trail is half as long and cleaner
    #[serde(default)]
    blur_short: bool,
    // length of the trail in 60ths of a second. None: a job from before it could be chosen, a frame of the video
    #[serde(default)]
    blur_len: Option<f64>,
    // frame rate of the raw footage we build from: our own recording or the last render's
    #[serde(skip)]
    src_fps: u32,
    fov: u32,
    width: u32,
    height: u32,
    crf: u32,
    vm_fov: f32,
    vm_x: f32,
    vm_y: f32,
    vm_z: f32,
    voice_indices: i64,
    voice_indices_high: i64,
    // voice chat during the victim POV replay too; off there by default
    #[serde(default)]
    replay_voice: bool,
    // victim POV replay overlay: viewfinder frame, "● REC", "VICTIM POV"
    #[serde(default = "yes")]
    replay_mark: bool,
    // h264_nvenc / h264_amf / h264_qsv when GPU encoding is on (see detect_gpu_encoder)
    #[serde(default)]
    gpu_encoder: Option<String>,
    #[serde(default)]
    slowmo: bool,
    #[serde(default)]
    damage: bool,
    #[serde(default)]
    xray: bool,
    #[serde(default)]
    hide_demo_ui: bool,
    // "Potato": graphics without lighting and with simplified models (POTATO_CMDS), like meme edits
    #[serde(default)]
    potato: bool,
    // "full": HUD as in the demo, "killfeed": killfeed only, "match": our own player HUD (hud_N frames),
    // "game": the real CS2 player HUD (mirv_pov from our HLAE hook, pov.rs)
    #[serde(default)]
    hud: String,
    // with the "game" HUD: the game shows who is talking
    #[serde(default)]
    voice_hud: bool,
    // Pixel world: which parts of it are on (pixel.rs)
    #[serde(default)]
    pixel: crate::rec::pixel::Parts,
    // Pressed keys and speed over the video, same hud_N frames, works with any HUD mode
    #[serde(default)]
    keys: bool,
    // whose moment it is, in the same frames
    #[serde(default)]
    nick: bool,
    #[serde(default)]
    stamp: String,
    #[serde(default)]
    music: Option<MusicJob>,
    // the picked track: fitted to the kills and put under the finished videos (place_track, add_track)
    #[serde(default)]
    track: Option<TrackJob>,
    // when every word of its lyrics is sung: they get painted in the map (crate::mapwords)
    #[serde(skip)]
    words: Vec<crate::music::words::Word>,
    // "Rebuild without the game": take the last render's raw recording and apply effects again
    #[serde(default)]
    reuse_last: bool,
    // soft glow flash on every kill and its tint: "pink" | "white" | "gold"
    #[serde(default)]
    kill_flash: bool,
    #[serde(default)]
    flash_color: String,
    #[serde(default)]
    hs_zoom: bool,
    // edit pack (edit_filter): grade with glow, punch-in and RGB split on kills, cinema bars
    #[serde(default)]
    edit_fx: bool,
    #[serde(default)]
    edit_parts: EditParts,
    // in-game key that starts recording (bind name in CS2: f10, ins, home…)
    #[serde(default = "default_start_key")]
    start_key: String,
    // stretch 4:3 to 16:9 (stretched, like pro players)
    #[serde(default)]
    stretch: bool,
    // several clips get merged into one reel; keep_parts keeps the separate clips next to it
    #[serde(default = "yes")]
    merge: bool,
    #[serde(default)]
    keep_parts: bool,
    // a light copy of every finished video next to it, see phone_copy
    #[serde(default)]
    phone: bool,
    // multi-demo montage: clips go as separate part_NN.mp4 files into this folder, no reel and no notification
    #[serde(default)]
    parts_dir: Option<String>,
    // what the light of every demo needs (light.rs) and which of them a clip is from; empty without "Real light"
    #[serde(default)]
    lights: Vec<crate::rec::light::Scene>,
    #[serde(default)]
    light_of: Vec<Option<usize>>,
    // "After rain": puddles and wet floors
    #[serde(default)]
    rain: bool,
    // recording through ReShade with the HLAE addon (reshade.rs)
    #[serde(default)]
    reshade: bool,
    // "Mega quality": our own grain-free ReShade preset (reshade.rs, ULTRA), recording at 2x size
    // (a borderless game window, since a normal Windows window can't be bigger than the screen), then
    // lanczos downscale, light denoise and sharpening at the final size
    #[serde(default)]
    ultra: bool,
}

// how many times bigger the frame is recorded with "Mega quality"
const ULTRA_SS: u32 = 2;
fn yes() -> bool { true }
fn three() -> u32 { 3 }
// Recording frame rate cap: above it recording and assembly take too long and the difference is invisible
const MAX_REC_FPS: u32 = 960;

// How many times more often we record than the final video: blur gets the chosen subframe count
// (within MAX_REC_FPS), slow-mo and choruses get at least 3 so the slowdown uses real frames, the small
// speed changes for a track get 2
fn rec_mult(j: &Job) -> u32 {
    let need = if j.slowmo || j.edit_fx || j.clips.iter().any(|c| !c.drops.is_empty()) { 3 } else if j.track.is_some() { 2 } else { 1 };
    let blur = if j.blur { j.blur_samples.clamp(3, (MAX_REC_FPS / j.fps.max(1)).max(3)) } else { 1 };
    need.max(blur)
}

// Blur: a sliding blend of recorded subframes, before fps= sampling. The window is all mult subframes
// of a frame (360° shutter) or half (180°). With 4+ subframes the weights taper toward the window edges
// so the trail has no hard edge. 3 equal subframes is the old blur look.
fn blur_filter(mult: u32, short: bool) -> Option<String> {
    let n = if short { mult.div_ceil(2) } else { mult };
    if n < 2 { return None; }
    if n <= 3 { return Some(format!("tmix=frames={n}")); }
    let w: Vec<String> = (0..n)
        .map(|i| format!("{:.2}", 0.5 + 0.5 * (std::f64::consts::PI * (i as f64 + 0.5) / n as f64).sin()))
        .collect();
    Some(format!("tmix=frames={n}:weights='{}'", w.join(" ")))
}

// How much a picture d frames away from the middle counts in an exposure of n: flat, soft at both ends
fn exposure(d: f64, n: f64) -> f64 {
    let (half, soft) = (n / 2.0, n * 0.2);
    let d = d.abs();
    if d >= half { 0.0 } else if d <= half - soft { 1.0 } else { 0.5 + 0.5 * (std::f64::consts::PI * (d - half + soft) / soft).cos() }
}

// Blur with a trail of a chosen length (60ths of a second), exposed like on the CS:GO tab. tmix looks only back, so
// the picture is moved to the middle of its window, or a long trail would come later than the sound.
// Every stretch of the recording is blended on its own: shots on both sides of a jump must not mix. After a jump the
// game shows the old camera for almost two ticks, the last picture before the jump stands there instead. The same at
// the start of a clip, where the first good picture stands.
// Reads [from], writes [vb]
fn long_blur(from: &str, len: f64, src_fps: u32, jumps: &[f64]) -> Option<String> {
    let n = (len / 60.0 * src_fps as f64).round() as usize;
    if n < 2 { return None; }
    let mid = (n - 1) as f64 / 2.0;
    let w: Vec<String> = (0..n).map(|i| format!("{:.2}", exposure(i as f64 - mid, n as f64))).collect();
    let mix = format!("tmix=frames={n}:weights='{}'", w.join(" "));
    let k = (n - 1) / 2;
    // before, after: how many pictures stand still on both sides. All in one tpad, a second one adds nothing
    let mix = |before: u64, after: u64| {
        let start = if before > 0 { format!("start={before}:start_mode=clone:") } else { String::new() };
        format!("setpts=PTS-STARTPTS,fps={src_fps},tpad={start}stop={}:stop_mode=clone,{mix},trim=start_frame={k},setpts=PTS-STARTPTS", k as u64 + after)
    };
    let mut at: Vec<u64> = jumps.iter().map(|t| (t * src_fps as f64).round() as u64).filter(|f| *f > 0).collect();
    at.dedup();
    let late = (2.0 / TICKRATE * src_fps as f64).ceil() as u64 + 1;
    if at.is_empty() { return Some(format!("[{from}]trim=start_frame={late},{}[vb];", mix(late, 0))); }
    let parts = at.len() + 1;
    let mut g = format!("[{from}]split={parts}{};", (0..parts).map(|i| format!("[bs{i}]")).collect::<String>());
    for i in 0..parts {
        let a = if i == 0 { late } else { at[i - 1] + late };
        let b = at.get(i).map_or(String::new(), |b| format!(":end_frame={b}"));
        g += &format!("[bs{i}]trim=start_frame={a}{b},{}[bp{i}];", mix(if i == 0 { late } else { 0 }, if i + 1 < parts { late } else { 0 }));
    }
    Some(g + &(0..parts).map(|i| format!("[bp{i}]")).collect::<String>() + &format!("concat=n={parts}[vb];"))
}

// Seconds where the recording of a clip jumps: the end of the clip, every replay, the spawn reaction, every insert.
// The last one is the end of all
fn jumps(cl: &Clip) -> Vec<f64> {
    let mut t = cl.end.saturating_sub(cl.start) as f64 / TICKRATE;
    let mut out = vec![t];
    let parts = replays(cl).iter().map(|(a, b, _)| b.saturating_sub(*a) as f64 / TICKRATE).chain([tail_secs(cl)])
        .chain(cl.inserts.iter().map(|i| (i.to.saturating_sub(i.from) + i.from.min(INSERT_LEAD)) as f64 / TICKRATE)).collect::<Vec<_>>();
    for p in parts { t += p; out.push(t); }
    out
}

// Transition between clips in a reel, seconds (the track is shifted by it)
const REEL_XFADE: f64 = 0.35;
// "Potato": CS2 cheat cvars (they work in demos with sv_cheats 1). Lighting and shadows off, so walls
// glow in flat texture color, surfaces are flat without normal maps, textures blurry, models at the
// lowest LOD. The game closes after the render, so nothing needs restoring.
const POTATO_CMDS: &str = "sv_cheats 1\nmat_fullbright 1\nmat_disable_normal_mapping 1\nr_texture_stream_mip_bias 3\nsc_force_lod_level 3\n";
const POTATO_GRADE: &str = "eq=contrast=1.3:saturation=1.5:gamma=0.8";

fn media_duration(ff: &Path, path: &Path) -> Option<f64> {
    let mut cmd = Command::new(ff);
    cmd.arg("-hide_banner").arg("-i").arg(path);
    no_window(&mut cmd);
    let out = cmd.output().ok()?;
    let log = String::from_utf8_lossy(&out.stderr);
    let t = log.split("Duration: ").nth(1)?.split(',').next()?;
    Some(t.trim().split(':').filter_map(|x| x.parse::<f64>().ok()).fold(0.0, |acc, x| acc * 60.0 + x))
}

// Video frame size from ffmpeg output ("Video: h264 ..., 3840x2160 [SAR ...]")
fn media_size(ff: &Path, path: &Path) -> Option<(u32, u32)> {
    let mut cmd = Command::new(ff);
    cmd.arg("-hide_banner").arg("-i").arg(path);
    no_window(&mut cmd);
    let out = cmd.output().ok()?;
    let log = String::from_utf8_lossy(&out.stderr);
    let line = log.lines().find(|l| l.contains("Video:"))?;
    line.split(|c: char| c == ',' || c == ' ').find_map(|w| {
        let (a, b) = w.split_once('x')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    })
}

/// Ends the name of a light copy
pub const PHONE: &str = " (phone)";

// 1080p for a good picture and 720p for a small one, by the short side. Phones want sides that divide well
fn phone_size(w: u32, h: u32) -> (u32, u32) {
    let short = w.min(h).max(1);
    let k = if short >= 900 { 1080.0 } else { 720.0 } / short as f64;
    let side = |x: u32| ((x as f64 * k / 8.0).round() as u32 * 8).max(8);
    (side(w), side(h))
}

// A light copy for phones and messengers. The video itself has no limit on bits per second (it's 100 Mbit and more on some
// GPUs) and up to 240 frames, phones stop in the middle of that. None: it didn't work out or the render was stopped
fn phone_copy(ff: &Path, video: &Path, fps: u32, stop: &dyn Fn() -> bool, on_progress: &dyn Fn(f64)) -> Option<PathBuf> {
    let (w, h) = media_size(ff, video)?;
    let secs = media_duration(ff, video)?.max(0.1);
    let (w, h) = phone_size(w, h);
    let dst = video.with_file_name(format!("{}{PHONE}.mp4", video.file_stem()?.to_string_lossy()));
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-nostats", "-progress", "pipe:1", "-y", "-i"]).arg(video)
        .args(["-vf", &format!("{}scale={w}:{h}:flags=lanczos,setsar=1", if fps > 60 { "fps=60," } else { "" })])
        // a CPU encoder: the same result on every computer, and it keeps to the limit
        .args(["-c:v", "libx264", "-preset", "fast", "-profile:v", "high", "-level:v", "4.2", "-crf", "20", "-maxrate", "18M", "-bufsize", "24M", "-g", "120", "-pix_fmt", "yuv420p"])
        .args(["-c:a", "copy", "-movflags", "+faststart"]).arg(&dst)
        .stdout(std::process::Stdio::piped());
    no_window(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    if let Some(out) = child.stdout.take() {
        use std::io::BufRead;
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if stop() { let _ = child.kill(); break; }
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok()) {
                on_progress((us / 1e6 / secs).clamp(0.0, 1.0));
            }
        }
    }
    let ok = child.wait().is_ok_and(|s| s.success()) && fs::metadata(&dst).is_ok_and(|m| m.len() > 0);
    if !ok { let _ = fs::remove_file(&dst); }
    ok.then_some(dst)
}

// Ceiling of Pixel world sound: leaves AAC room for its overshoot
const PIXEL_CEIL: f32 = 0.8;

// Reel from clips with a short "slide sideways" transition (xfade smoothleft, hblur with the edit pack) and crossfaded audio.
// The video is re-encoded (the transition makes new frames), so the encoder is the same as for clips.
fn reel_with_transitions(ff: &Path, parts: &[PathBuf], dst: &Path, enc: Option<&str>, crf: u32, whip: bool, limit: bool, on_progress: &dyn Fn(f64)) -> bool {
    // edit pack: a blurred swipe instead of the plain slide
    let kind = if whip { "hblur" } else { "smoothleft" };
    let Some(durs) = parts.iter().map(|p| media_duration(ff, p)).collect::<Option<Vec<f64>>>() else { return false };
    if durs.iter().any(|d| *d <= REEL_XFADE * 2.0) { return false; }
    let mut g = String::new();
    let (mut v, mut a) = ("[0:v]".to_string(), "[0:a]".to_string());
    let mut offset = 0.0;
    for i in 1..parts.len() {
        offset += durs[i - 1] - REEL_XFADE;
        g += &format!("{v}[{i}:v]xfade=transition={kind}:duration={REEL_XFADE}:offset={offset:.3}[xv{i}];");
        g += &format!("{a}[{i}:a]acrossfade=d={REEL_XFADE}[xa{i}];");
        v = format!("[xv{i}]");
        a = format!("[xa{i}]");
    }
    // Pixel world sounds are loud and sharp: encoded a second time they jump over the ceiling and crackle
    if limit {
        g += &format!("{a}alimiter=limit={PIXEL_CEIL}:level=disabled[al];");
        a = "[al]".into();
    }
    g.pop();
    let total = (durs.iter().sum::<f64>() - REEL_XFADE * (parts.len() - 1) as f64).max(1.0);
    let mut cmd = Command::new(ff);
    // -progress: "out_time_us=..." lines on stdout, so the bar moves during the (long) re-encode
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-y"]);
    for p in parts { cmd.arg("-i").arg(p); }
    cmd.arg("-filter_complex").arg(&g).args(["-map", &v, "-map", &a]).args(codec_args(enc, crf))
        .args(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]).arg(dst)
        .stdout(std::process::Stdio::piped());
    no_window(&mut cmd);
    let Ok(mut child) = cmd.spawn() else { return false };
    if let Some(out) = child.stdout.take() {
        use std::io::BufRead;
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok()) {
                on_progress((us / 1e6 / total).clamp(0.0, 1.0));
            }
        }
    }
    child.wait().map(|s| s.success()).unwrap_or(false) && dst.exists()
}

// Merges finished clips into one reel: they share codecs, resolution and fps
fn concat_clips(ff: &Path, parts: &[PathBuf], dst: &Path, list: &Path) -> bool {
    let body: String = parts.iter()
        .map(|p| format!("file '{}'\n", p.to_string_lossy().replace('\\', "/").replace('\'', "'\\''")))
        .collect();
    if fs::write(list, body).is_err() { return false; }
    let mut cmd = Command::new(ff);
    // video is copied as is; audio is rebuilt because copying AAC repeated timestamps at the clip
    // joins and ffmpeg broke the merge. -xerror: any error is a failure
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-xerror", "-f", "concat", "-safe", "0", "-i"]).arg(list)
        .args(["-c:v", "copy", "-c:a", "aac", "-ar", "48000", "-b:a", "192k", "-movflags", "+faststart"]).arg(dst);
    no_window(&mut cmd);
    let ok = cmd.status().map(|s| s.success()).unwrap_or(false) && dst.exists();
    let _ = fs::remove_file(list);
    ok
}
fn default_start_key() -> String { "f10".into() }

// A file name not given out yet in this render and not on disk: "R07 3K (2).mp4" for the second one
fn unique_name(dst: PathBuf, names: &mut HashSet<PathBuf>) -> PathBuf {
    let stem = dst.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = dst.extension().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mut out = dst.clone();
    let mut k = 2;
    while names.contains(&out) || out.exists() {
        out = dst.with_file_name(format!("{stem} ({k}).{ext}"));
        k += 1;
    }
    names.insert(out.clone());
    out
}

// Consecutive finished clips of one piece group (Clip::group) as index ranges.
// A clip without a group is a range of one.
fn group_runs(info: &[(Option<u32>, u32, usize)]) -> Vec<std::ops::Range<usize>> {
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, (g, _, _)) in info.iter().enumerate() {
        match runs.last_mut() {
            Some(r) if g.is_some() && info[r.start].0 == *g => r.end = i + 1,
            _ => runs.push(i..i + 1),
        }
    }
    runs
}

// The last render's raw recording (take folders) is kept in <out>/.clipforge_last together with this
// description: rebuilding is only possible if the clips, resolution and recording frame rate match.
pub(crate) const LAST_DIR: &str = ".clipforge_last";
// A merged clip's raw footage goes to the "Rebuild without the game" cache only while there's more than
// this free on the disk, otherwise it's deleted right away: 360 fps raw weighs tens of GB and piling it
// up shouldn't fill the disk mid-render (preflight.rs estimates space exactly this way)
const KEEP_RAW_FREE: u64 = 20 * 1024 * 1024 * 1024;
#[derive(Serialize, Deserialize, PartialEq, Clone)]
pub struct LastRender {
    pub clips: Vec<(u32, u32)>,
    pub width: u32,
    pub height: u32,
    pub rec_fps: u32,
    #[serde(default)]
    pub takes: usize,
    // each piece's demo: the recording is only reusable for the same demos
    #[serde(default)]
    pub demos: Vec<String>,
    // moment count (finished clips): a moment with cut gaps was recorded as several pieces
    #[serde(default)]
    pub moments: usize,
}

fn read_last(out: &Path) -> Option<LastRender> {
    let dir = out.join(LAST_DIR);
    let mut m: LastRender = serde_json::from_str(&fs::read_to_string(dir.join("meta.json")).ok()?).ok()?;
    m.takes = takes(&dir).len();
    Some(m)
}

// "Before / after": which raw take became which finished clip, plus the slow-mo segments, so a second
// of the finished clip can be mapped back to the raw recording. Lives in the cache next to the take folders.
#[derive(Serialize, Deserialize, Clone)]
pub struct CompareItem {
    pub name: String,
    pub out: String,
    pub take: String,
    pub dur: f64,
    pub segs: Vec<(f64, Option<f64>, f64)>,
}

pub fn compare_list(out: String) -> Vec<CompareItem> {
    let list: Vec<CompareItem> = fs::read_to_string(Path::new(&out).join(LAST_DIR).join("compare.json")).ok()
        .and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    list.into_iter().filter(|c| Path::new(&c.out).exists() && Path::new(&c.take).exists()).collect()
}


// What's in the last render's cache (for the "Rebuild without the game" button)
pub fn last_render(out: String) -> Option<LastRender> {
    read_last(Path::new(&out)).filter(|m| m.takes > 0 && m.takes == m.clips.len())
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MusicJob {
    path: String,
    // track start second (picked to fit the chorus)
    offset: f64,
    music_vol: f32,
    game_vol: f32,
    // beat effects: "zoom" | "shake" | "both" (None is off) and strength (1 is normal)
    #[serde(default)]
    beat_fx: Option<String>,
    #[serde(default = "one")]
    beat_amount: f32,
    // the track plays through the whole video, over the cuts, and starts over when it ends (flow_music)
    #[serde(default)]
    flow: bool,
}
fn one() -> f32 { 1.0 }

// One track under the whole video: every clip picks it up where the previous one left off, with fades only
// at the ends of a file. Clips land in one file when they are merged into a reel or are pieces of one moment.
fn flow_music(j: &mut Job) {
    if !j.music.as_ref().is_some_and(|m| m.flow) { return; }
    let from = j.music.as_ref().map_or(0.0, |m| m.offset);
    let n = j.clips.len();
    let joined = |i: usize| i > 0 && i < n && (j.merge || (j.clips[i].group.is_some() && j.clips[i].group == j.clips[i - 1].group));
    let mut at = from;
    let plan: Vec<(f64, bool, bool)> = (0..n).map(|i| {
        if !joined(i) {
            at = from;
        } else if j.clips[i].group.is_none() || j.clips[i].group != j.clips[i - 1].group {
            at = (at - REEL_XFADE).max(0.0);
        }
        let start = at;
        at += out_duration(j, &j.clips[i]);
        (start, !joined(i), !joined(i + 1))
    }).collect();
    for (cl, (start, first, last)) in j.clips.iter_mut().zip(plan) {
        cl.music_start = Some(start);
        cl.music_fade_in = Some(first);
        cl.music_fade_out = Some(last);
    }
}

#[derive(Deserialize, Clone)]
pub struct TrackJob {
    pub path: PathBuf,
    /// 0..1, the user's balance
    pub volume: f32,
    /// synced lyrics for the edit pack: second and text
    #[serde(default)]
    pub lines: Vec<(f64, String)>,
}

// The sound of the track for every finished video, and where each clip is in it
#[derive(Default)]
struct Placed {
    // (video, second in it) by clip number
    clips: Vec<(usize, f64)>,
    // (sound file, clips in the video)
    videos: Vec<(PathBuf, usize)>,
    // lyrics were asked for, but nobody sings under the clips
    quiet: bool,
}

// The same fit as in "Listen with kills": bends the clips a little so that the kills land on beats and writes
// one sound file per video. The files are put under the videos at the very end, when all merging is done.
fn place_track(j: &mut Job, ff: &Path, dir: &Path) -> Result<Placed, String> {
    use crate::music::{fit, load, mix};
    let Some(t) = j.track.clone() else { return Ok(Placed::default()) };
    let pcm = load::decode(ff, &t.path).map_err(|e| e.text())?;
    let rhythm = load::rhythm(&t.path, &pcm);
    if !t.lines.is_empty() {
        let lines: Vec<crate::music::lyrics::Line> = t.lines.iter().map(|(at, text)| crate::music::lyrics::Line { at: *at, text: text.clone() }).collect();
        j.words = crate::music::words::find(&t.path, &pcm, &rhythm, &lines);
    }
    let mut out = Placed::default();
    let mut i = 0;
    let mut heard = false;
    for (n, v) in videos(j).iter().enumerate() {
        let f = fit::fit(&rhythm, &v.timeline);
        let file = dir.join(format!("track_{n}.wav"));
        mix::write_wav(&file, &load::music(&pcm, &rhythm, v, &f, t.volume)).map_err(|e| e.to_string())?;
        let starts: Vec<f64> = std::iter::once(0.0).chain(v.timeline.cuts.iter().copied()).collect();
        let mut at = 0.0;
        for (k, &from) in starts.iter().enumerate() {
            let len = out_duration(j, &j.clips[i]);
            let segs = clip_segs(j, &j.clips[i]);
            let (speed, end) = clip_speed(&f.speed, (from, len), at, &v.timeline.kills, &insert_windows(&segs, &j.clips[i]));
            j.clips[i].speed = speed;
            j.clips[i].song = f.offset + at;
            heard |= j.words.iter().any(|w| w.from < f.offset + end && w.to > f.offset + at);
            out.clips.push((n, at));
            // the next one starts under the end of this one in a reel, and right after it inside a moment
            at = end - starts.get(k + 1).map_or(0.0, |&next| (from + len - next).max(0.0));
            i += 1;
        }
        out.videos.push((file, starts.len()));
    }
    if !heard {
        // nothing to write on the walls: no need to record the depth and the clean picture
        out.quiet = !t.lines.is_empty();
        j.words.clear();
    }
    Ok(out)
}

// The part of the video's speed changes that falls on one clip: it is at from..from + len of the video, and at
// second `at` of the changed one. Returns the clip's own list and where it ends. Transitions have a fixed length,
// so a clip may start a few hundredths off its place: the part before its first kill takes that up. An insert plays at one speed.
fn clip_speed(speed: &[(f64, f64, f64)], (from, len): (f64, f64), at: f64, kills: &[crate::music::fit::Kill], inserts: &[(f64, f64)]) -> (Vec<(f64, f64, f64)>, f64) {
    use crate::music::fit::map;
    let mut marks: Vec<f64> = speed.iter().map(|s| s.1 - from).filter(|&t| inserts.iter().all(|w| t <= w.0 || t >= w.1)).collect();
    marks.extend(inserts.iter().flat_map(|w| [w.0, w.1]));
    // back in place before the first kill
    marks.extend(kills.iter().map(|k| k.at - from - 0.12).find(|&t| t > 0.0));
    marks.retain(|&t| t > 0.3 && t < len - 0.02);
    marks.push(len);
    marks.sort_by(f64::total_cmp);
    marks.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    let (mut a, mut ta, mut out) = (0.0, at, Vec::new());
    for b in marks {
        let tb = map(speed, from + b);
        if tb - ta > 1e-6 && b > a {
            out.push((a, b, (b - a) / (tb - ta)));
            (a, ta) = (b, tb);
        }
    }
    (out, ta)
}

// Second of the file its picture starts at: merging leaves it a frame or two after zero, together with the game's sound
fn video_start(ff: &Path, video: &Path) -> f64 {
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-copyts", "-i"]).arg(video)
        .args(["-map", "0:v", "-c", "copy", "-frames:v", "1", "-f", "framecrc", "-"]);
    no_window(&mut cmd);
    let out = cmd.output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    first_pts(&out).filter(|t| (0.0..0.5).contains(t)).unwrap_or(0.0)
}

fn first_pts(framecrc: &str) -> Option<f64> {
    let (n, d) = framecrc.lines().find_map(|l| l.strip_prefix("#tb 0: "))?.trim().split_once('/')?;
    let pts: f64 = framecrc.lines().find(|l| !l.starts_with('#'))?.split(',').nth(2)?.trim().parse().ok()?;
    Some(pts * n.parse::<f64>().ok()? / d.parse::<f64>().ok()?)
}

// Puts the track under a finished video, the picture is copied as it is. `last`: the track was made for exactly
// this video and fades out by itself, otherwise (a crashed game, a clip kept from a reel) it fades out here.
fn add_track(ff: &Path, video: &Path, wav: &Path, at: f64, last: bool) -> bool {
    let Some(secs) = media_duration(ff, video) else { return false };
    let tmp = video.with_extension("track.mp4");
    // the track goes from the first frame, not from the start of the file
    let from = at - video_start(ff, video);
    let wait = if from < 0.0 { format!("adelay=delays={}S:all=1", (-from * 48000.0).round()) } else { "anull".into() };
    let fade = if last { String::new() } else { format!(",afade=t=out:st={:.3}:d=1.2", (secs - 1.2).max(0.0)) };
    let run = |game: bool| {
        let mut cmd = Command::new(ff);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"]).arg(video)
            .args(["-ss", &format!("{:.4}", from.max(0.0)), "-i"]).arg(wav);
        let g = if game {
            format!("[1:a]{wait}{fade}[m];[0:a]{AUDIO_FMT}[g];[g][m]amix=inputs=2:duration=first:normalize=0,alimiter=limit=0.8:level=disabled[a]")
        } else {
            format!("[1:a]{wait}{fade}[a]")
        };
        cmd.args(["-filter_complex", &g, "-map", "0:v", "-map", "[a]", "-c:v", "copy", "-c:a", "aac", "-b:a", "256k", "-t", &format!("{secs:.3}"), "-movflags", "+faststart"]).arg(&tmp);
        no_window(&mut cmd);
        cmd.status().is_ok_and(|s| s.success()) && fs::metadata(&tmp).is_ok_and(|m| m.len() > 0)
    };
    // a recording without the game's sound has nothing to mix with
    let ok = (run(true) || run(false)) && fs::rename(&tmp, video).is_ok();
    if !ok { let _ = fs::remove_file(&tmp); }
    ok
}

/// A finished video as these settings make it: where its kills and shots are. A track is fitted to it (crate::music)
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Video {
    pub timeline: crate::music::fit::Timeline,
    /// the player's shots, seconds of the video
    pub shots: Vec<f64>,
    pub rounds: Vec<u32>,
}

// Same files as flow_music sees: a reel is one video, otherwise every moment is
pub(crate) fn videos(j: &Job) -> Vec<Video> {
    let same = |a: &Clip, b: &Clip| a.group.is_some() && a.group == b.group;
    let mut out: Vec<Video> = Vec::new();
    let mut i = 0;
    while i < j.clips.len() {
        // pieces of one moment
        let n = 1 + j.clips[i + 1..].iter().take_while(|c| same(c, &j.clips[i])).count();
        let moment = &j.clips[i..i + n];
        i += n;
        if out.is_empty() || !j.merge {
            out.push(Video::default());
        } else if let Some(v) = out.last_mut() {
            // clips of a reel flow into each other
            v.timeline.secs = (v.timeline.secs - REEL_XFADE).max(0.0);
        }
        let Some(v) = out.last_mut() else { continue };
        let kills = moment.iter().map(|c| c.kill_ticks.len()).sum::<usize>();
        let last = moment.iter().flat_map(|c| &c.kill_ticks).max();
        v.rounds.push(moment[0].round);
        for cl in moment {
            let from = v.timeline.secs;
            if from > 0.0 { v.timeline.cuts.push(from); }
            let segs = clip_segs(j, cl);
            let at = |tick: u32| from + out_time(&segs, tick.saturating_sub(cl.start) as f64 / TICKRATE);
            for &k in &cl.kill_ticks {
                // the kill that ends the biggest moment is the one for the drop
                let end = if Some(&k) == last { 0.6 + 0.25 * kills as f32 } else { 0.0 };
                let hs = if cl.hs_ticks.contains(&k) { 0.25 } else { 0.0 };
                v.timeline.kills.push(crate::music::fit::Kill { at: at(k), weight: 1.0 + hs + end });
            }
            v.shots.extend(cl.shot_ticks.iter().filter(|&&t| t >= cl.start && t <= cl.end).map(|&t| at(t)));
            let len = out_duration(j, cl);
            let mut acc = from;
            for &(a, b, s) in &segs {
                let d = b.map_or(from + len - acc, |b| (b - a) / s);
                if s < 0.99 { v.timeline.slow.push((acc, (acc + d).min(from + len))); }
                acc += d;
            }
            v.timeline.secs = from + len;
        }
        v.timeline.kills.sort_by(|a, b| a.at.total_cmp(&b.at));
        v.shots.sort_by(f64::total_cmp);
    }
    out
}

// A camera punch on every beat: the frame zooms in sharply and lets go over ~0.13 s, in shake mode
// it also shifts within that zoom. E(t) is a sum of decays.
pub(crate) fn beat_filter(beats: &[f64], mode: &str, amount: f32, w: u32, h: u32) -> Option<String> {
    if beats.is_empty() { return None; }
    let env = beats.iter()
        .map(|b| format!("if(gte(t,{b:.3}),exp(-(t-{b:.3})/0.13),0)"))
        .collect::<Vec<_>>().join("+");
    let a = amount as f64;
    // shake needs margins, so there's a small zoom even in "shake only" mode
    let (zoom, shake) = match mode { "shake" => (0.025 * a, 0.9), "both" => (0.05 * a, 0.9), _ => (0.06 * a, 0.0) };
    let z = format!("(1+{zoom:.4}*min(1,{env}))");
    Some(format!(
        "scale=w='trunc(iw*{z}/2)*2':h='trunc(ih*{z}/2)*2':eval=frame,\
         crop=w={w}:h={h}:x='(iw-ow)/2*(1+{shake}*sin(97*t))':y='(ih-oh)/2*(1+{shake}*cos(89*t))'"
    ))
}

// Kill flash: 0.06 s before the kill the frame softly blows out with a blurred copy of itself
// (screen blending gives the glow) with a light tint, then fades over ~0.25 s.
// kills are kill seconds on the final timeline. Filters only run inside the flash windows.
// Flash strength changes via sendcmd (dir/flash.cmd) once per frame. It used to be a per-pixel blend
// expression over all kills at once, and an edit with 20 kills took ~12 minutes to build.
// ffmpeg has to run with dir as the working directory (the graph uses a relative command file name).
pub(crate) fn flash_filter(kills: &[f64], color: &str, h: u32, dir: &Path) -> Option<String> {
    if kills.is_empty() { return None; }
    let env = |t: f64| kills.iter().map(|&k| {
        if t >= k - 0.06 && t < k { ((t - k + 0.06) / 0.06).powi(2) }
        else if t >= k && t <= k + 0.9 { (-(t - k) / 0.25).exp() } else { 0.0 }
    }).sum::<f64>().min(1.0);
    let end = kills.iter().cloned().fold(0.0, f64::max) + 1.0;
    let (mut cmds, mut prev, mut f) = (String::new(), -1.0, 0u32);
    loop {
        let t = f as f64 / 240.0;
        if t > end { break; }
        let v = (env(t) * 0.85 * 1000.0).round() / 1000.0;
        if v != prev { cmds += &format!("{t:.4} blend@kf all_opacity {v};\n"); prev = v; }
        f += 1;
    }
    fs::write(dir.join("flash.cmd"), cmds).ok()?;
    let enable = kills.iter().map(|k| format!("between(t,{:.3},{:.3})", k - 0.06, k + 0.9)).collect::<Vec<_>>().join("+");
    // glow tint (RGB): pink, gold or pure white
    let tint = match color {
        "white" => "",
        "gold" => ",colorchannelmixer=rr=1.08:gg=0.98:bb=0.8",
        _ => ",colorchannelmixer=rr=1.08:rb=0.06:gg=0.86:bb=1.06:br=0.05",
    };
    let sigma = (h as f64 / 27.0).round();
    Some(format!(
        "sendcmd=f=flash.cmd,format=gbrp,split[kfa][kfb];[kfb]gblur=sigma={sigma}:enable='{enable}'{tint}[kfg];\
         [kfa][kfg]blend@kf=all_mode=screen:all_opacity=0:enable='{enable}',format=yuv420p"
    ))
}

// Camera push toward a lyrics line: keys are [start, end, x, y] on the final timeline, x/y as frame fractions.
// Over 0.35 s the camera pulls 12% toward the line (beside the crosshair), easing in and out, holds,
// then releases the same way. Only a few lines get the zoom, the caller picks them.
fn text_zoom_filter(keys: &[[f64; 4]], w: u32, h: u32) -> Option<String> {
    if keys.is_empty() { return None; }
    // smooth 0..1..0 step over [a, b]; st/ld are ffmpeg expression registers
    let s = |a: f64, b: f64| format!(
        "(st(0,clip(min((t-{a:.3})/0.35,({b:.3}-t)/0.35),0,1))*0+if(lt(ld(0),0.5),4*pow(ld(0),3),1-pow(2-2*ld(0),3)/2))"
    );
    let env = keys.iter().map(|k| s(k[0], k[1])).collect::<Vec<_>>().join("+");
    let px = keys.iter().map(|k| format!("{}*{:.4}", s(k[0], k[1]), (k[2] - 0.5) * 0.9)).collect::<Vec<_>>().join("+");
    let py = keys.iter().map(|k| format!("{}*{:.4}", s(k[0], k[1]), (k[3] - 0.5) * 0.9)).collect::<Vec<_>>().join("+");
    let z = format!("(1+0.12*min(1,{env}))");
    Some(format!(
        "scale=w='trunc(iw*{z}/2)*2':h='trunc(ih*{z}/2)*2':eval=frame,\
         crop=w={w}:h={h}:x='clip((0.5+{px})*iw-ow/2,0,iw-ow)':y='clip((0.5+{py})*ih-oh/2,0,ih-oh)'"
    ))
}

// Headshot zoom: over 0.12 s the frame pushes toward the center (the crosshair, so the target's head),
// holds until +0.25 s and eases back by +0.6 s. kills are headshot seconds on the final timeline.
fn hs_zoom_filter(kills: &[f64], w: u32, h: u32) -> Option<String> {
    if kills.is_empty() { return None; }
    let env = kills.iter().map(|k| {
        let (a, b, c, d) = (k - 0.06, k + 0.06, k + 0.25, k + 0.6);
        format!(
            "if(between(t,{a:.3},{b:.3}),(1-cos(PI*(t-{a:.3})/0.12))/2,if(between(t,{b:.3},{c:.3}),1,\
             if(between(t,{c:.3},{d:.3}),(1+cos(PI*(t-{c:.3})/0.35))/2,0)))"
        )
    }).collect::<Vec<_>>().join("+");
    let z = format!("(1+0.28*min(1,{env}))");
    Some(format!(
        "scale=w='trunc(iw*{z}/2)*2':h='trunc(ih*{z}/2)*2':eval=frame,crop=w={w}:h={h}:x='(iw-ow)/2':y='(ih-oh)/2'"
    ))
}

// What of the edit pack goes over the picture; the third-person insert comes with the clip itself
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default)]
struct EditParts { hit: bool, bars: bool, color: bool }
impl Default for EditParts {
    fn default() -> Self { EditParts { hit: true, bars: true, color: true } }
}

// Edit pack, on the final timeline (seconds after slow-mo):
// - grade: cold shadows, neutral highlights, lifted blacks, slightly muted color, strong sharpening and a
//   soft glow from the bright parts (the warm look of the Cinematic preset gets pulled back to neutral);
// - punch-in and RGB split on the given kills (the moment's last one): the camera jumps 14% closer
//   in 0.06 s and eases back over ~0.7 s;
// - cinema bars over the given windows (the third-person insert), sliding in and out.
// Camera and bars move via sendcmd (dir/edit.cmd), one value set per output frame. ffmpeg runs with dir as working directory.
pub(crate) fn edit_filter(kills: &[f64], bars: &[(f64, f64)], color: bool, fps: u32, dur: f64, w: u32, h: u32, dir: &Path) -> Option<String> {
    let (wf, hf) = (w as f64, h as f64);
    let punch = |t: f64| kills.iter().map(|&k| {
        if t >= k - 0.06 && t < k { let x = (t - k + 0.06) / 0.06; x * x * (3.0 - 2.0 * x) }
        else if t >= k && t < k + 1.0 { (-(t - k) / 0.22).exp() } else { 0.0 }
    }).fold(0.0, f64::max);
    // close windows merged so the bars don't jump in and out
    let mut wins: Vec<(f64, f64)> = Vec::new();
    let mut sorted = bars.to_vec();
    sorted.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (a, b) in sorted {
        match wins.last_mut() {
            Some(l) if a <= l.1 + 0.6 => l.1 = l.1.max(b),
            _ => wins.push((a, b)),
        }
    }
    let ease = |x: f64| { let x = x.clamp(0.0, 1.0); x * x * (3.0 - 2.0 * x) };
    let bar = |t: f64| wins.iter().map(|&(a, b)| ease((t - a) / 0.2).min(ease((b - t) / 0.25))).fold(0.0, f64::max);
    let bar_h = hf * 0.1;
    let full = bar_h.ceil() as i64;

    let step = 1.0 / fps.max(1) as f64;
    let (mut cmds, mut prev) = (String::new(), (0u32, 0u32, 0i64, 0i64, -1i64));
    let mut f = 0u32;
    loop {
        let t = f as f64 * step;
        if t > dur + step { break; }
        let z = 1.0 + 0.14 * punch(t);
        let sw = ((wf * z / 2.0).round() * 2.0) as u32;
        let shh = ((hf * z / 2.0).round() * 2.0) as u32;
        let (x, y) = ((sw - w) as i64 / 2, (shh - h) as i64 / 2);
        let bh = (bar_h * bar(t)).round() as i64;
        let cur = (sw, shh, x, y, bh);
        if cur != prev {
            let mut c = Vec::new();
            if (cur.0, cur.1) != (prev.0, prev.1) { c.push(format!("scale@ed w {sw}, scale@ed h {shh}")); }
            if (cur.2, cur.3) != (prev.2, prev.3) { c.push(format!("crop@ed x {x}, crop@ed y {y}")); }
            // bars keep full height and slide in from outside the frame (h=0 in drawbox means "whole frame")
            if cur.4 != prev.4 { c.push(format!("drawbox@bt y {}, drawbox@bb y {}", bh - full, h as i64 - bh)); }
            cmds += &format!("{t:.4} {};\n", c.join(", "));
            prev = cur;
        }
        f += 1;
    }
    fs::write(dir.join("edit.cmd"), cmds).ok()?;
    let glow_sigma = (hf / 160.0).max(2.0).round();
    let shift = (hf / 150.0).round().max(2.0) as i64;
    let sharp = (hf / 1080.0 * 5.0).round().clamp(3.0, 9.0) as i64 | 1;
    let glitch = kills.iter().map(|k| format!("between(t,{:.3},{:.3})", k - 0.02, k + 0.14)).collect::<Vec<_>>().join("+");
    let grade = format!(
        "colorbalance=rs=-0.07:gs=-0.01:bs=0.07:rm=-0.04:gm=0.0:bm=0.03:rh=-0.02:gh=0.0:bh=0.01,\
         curves=all='0/0.035 0.25/0.245 0.75/0.77 1/1',eq=saturation=0.88:contrast=1.06,\
         format=gbrp,split[edb][edg];[edg]scale=iw/4:ih/4,curves=all='0/0 0.66/0 1/1',gblur=sigma={glow_sigma},scale={w}:{h}[edgl];\
         [edb][edgl]blend=all_mode=screen:all_opacity=0.22,format=yuv420p,unsharp={sharp}:{sharp}:0.8:{sharp}:{sharp}:0,vignette=angle=PI/6,"
    );
    let mut g = format!(
        "{}sendcmd=f=edit.cmd,scale@ed=w={w}:h={h}:flags=bicubic,crop@ed=w={w}:h={h}:x=0:y=0",
        if color { grade.as_str() } else { "" }
    );
    if !glitch.is_empty() {
        g += &format!(",rgbashift=rh=-{shift}:bh={shift}:enable='{glitch}'");
    }
    g += &format!(",drawbox@bt=x=0:y=-{full}:w={w}:h={full}:color=black:t=fill,drawbox@bb=x=0:y={h}:w={w}:h={full}:color=black:t=fill");
    Some(g)
}

// Victim POV replay overlay styled as a camera viewfinder: frame corners, blinking red "REC" dot,
// a "VICTIM POV" label (with the replay number if there are several), slightly muted color and a
// vignette. Only on the replay segment; w/h is the final frame (after 4:3 stretching).
fn replay_mark_filter(cl: &Clip, segs: &[(f64, Option<f64>, f64)], w: u32, h: u32) -> Option<String> {
    let reps = replays(cl);
    if reps.is_empty() { return None; }
    // replays are appended to the recording right after the clip, one after another
    let mut rec = cl.end.saturating_sub(cl.start) as f64 / TICKRATE;
    let wins: Vec<(f64, f64)> = reps.iter().map(|&(a, b, _)| {
        let t0 = rec;
        rec += b.saturating_sub(a) as f64 / TICKRATE;
        (out_time(segs, t0), out_time(segs, rec))
    }).collect();
    let (w0, w1) = (wins[0].0, wins.last()?.1);
    let on = format!("between(t,{w0:.3},{w1:.3})");
    let (wf, hf) = (w as f64, h as f64);
    let m = (hf * 0.045).round();
    let len = (hf * 0.075).round();
    let th = (hf / 300.0).round().max(2.0);
    let mut f: Vec<String> = vec![
        format!("eq=saturation=0.8:contrast=1.05:enable='{on}'"),
        format!("vignette=angle=PI/4.2:enable='{on}'"),
    ];
    let (r, b) = (wf - m, hf - m);
    for (x, y, bw, bh) in [
        (m, m, len, th), (m, m, th, len),
        (r - len, m, len, th), (r - th, m, th, len),
        (m, b - th, len, th), (m, b - len, th, len),
        (r - len, b - th, len, th), (r - th, b - len, th, len),
    ] {
        f.push(format!("drawbox=x={x}:y={y}:w={bw}:h={bh}:color=white@0.9:t=fill:enable='{on}'"));
    }
    if Path::new(DAMAGE_FONT).exists() {
        let font = DAMAGE_FONT.replacen(':', "\\:", 1);
        let fs = (hf / 24.0).round();
    // tx is the left padding, cy the vertical center of the line (all labels are centered on it)
        let (tx, cy) = (m + len * 0.45, m + len * 0.4 + fs * 0.5);
        let txt = |text: &str, size: f64, x: String, color: &str, en: &str| format!(
            "drawtext=fontfile='{font}':text='{text}':fontsize={size}:fontcolor={color}:borderw=2:bordercolor=black@0.6\
             :x={x}:y={cy}-th/2:enable='{en}'"
        );
    // the dot blinks once a second, like a camera
        f.push(txt("●", (fs * 1.5).round(), format!("{tx}"), "0xFF2D2D", &format!("{on}*lt(mod(t-{w0:.3},1),0.6)")));
        f.push(txt("REC", fs, format!("{}", tx + fs * 1.35), "white", &on));
        let n = wins.len();
        for (i, &(a, z)) in wins.iter().enumerate() {
            let label = if n > 1 { format!("VICTIM POV  {}/{n}", i + 1) } else { "VICTIM POV".into() };
            f.push(txt(&label, fs, format!("w-tw-{tx}"), "white", &format!("gte(t,{a:.3})*lt(t,{z:.3})")));
        }
    }
    Some(f.join(","))
}

// Recording second -> finished clip second. Segments go in output order and may jump around the
// recording (an insert comes from its end); a second cut out of the clip maps to where the cut is.
fn out_time(segs: &[(f64, Option<f64>, f64)], t: f64) -> f64 {
    // output start of every segment
    let mut starts = Vec::with_capacity(segs.len());
    let mut acc = 0.0;
    for &(a, b, s) in segs {
        starts.push(acc);
        acc += (b.unwrap_or(f64::INFINITY) - a) / s;
    }
    if let Some(i) = segs.iter().position(|&(a, b, _)| t >= a && t < b.unwrap_or(f64::INFINITY)) {
        return starts[i] + (t - segs[i].0) / segs[i].2;
    }
    // cut out of the clip: where the next recorded piece starts
    segs.iter().enumerate().filter(|(_, s)| s.0 > t).min_by(|x, y| x.1.0.partial_cmp(&y.1.0).unwrap())
        .map_or(acc, |(i, _)| starts[i])
}

// an insert seeks this many ticks before its window: right after a seek players still stand where they
// were (a body could fill the frame), the lead is recorded and cut off
const INSERT_LEAD: u32 = 64;

// slow-mo speed of an insert: the recording has at least 3 frames per output frame, so 0.4 still uses real frames
const INSERT_SPEED: f64 = 0.4;

// Output timeline of a clip: (recording start, end, speed) in output order. Slow-mo segments of the clip;
// with inserts the clip is cut a moment after the kill, the insert (from the end of the recording) plays
// slowed down, and the clip goes on from where the insert ends.
fn clip_segs(j: &Job, cl: &Clip) -> Vec<(f64, Option<f64>, f64)> {
    crate::music::fit::compose(&own_segs(j, cl), &cl.speed)
}

// The same without the track's speed changes
fn own_segs(j: &Job, cl: &Clip) -> Vec<(f64, Option<f64>, f64)> {
    let mut segs = if !j.slowmo && cl.drops.is_empty() {
        vec![(0.0, None, 1.0)]
    } else {
        let kills: Vec<f64> = if j.slowmo { cl.kill_ticks.iter().map(|&k| (k as f64 - cl.start as f64) / TICKRATE).collect() } else { vec![] };
        slowmo_segments(&kills, &cl.drops)
    };
    if cl.inserts.is_empty() { return segs; }
    let clip_len = cl.end.saturating_sub(cl.start) as f64 / TICKRATE;
    let mut src = insert_base(cl);
    if let Some(l) = segs.last_mut() { if l.1.is_none() { l.1 = Some(src); } }
    let mut list: Vec<&Insert> = cl.inserts.iter().collect();
    list.sort_by_key(|x| x.kill);
    for ins in list {
        let lead = ins.from.min(INSERT_LEAD) as f64 / TICKRATE;
        let n = ins.to.saturating_sub(ins.from) as f64 / TICKRATE + lead;
        let seg = (src + lead, Some(src + n), INSERT_SPEED);
        src += n;
        let cut = ((ins.kill as f64 - cl.start as f64) / TICKRATE + 0.06).clamp(0.0, clip_len);
        let resume = ((ins.to as f64 - cl.start as f64) / TICKRATE).clamp(cut, clip_len);
        let mut out = Vec::new();
        let mut placed = false;
        for &(a, b, s) in &segs {
            let e = b.unwrap_or(f64::INFINITY);
            if e <= cut || a >= resume {
                if a >= resume && !placed { out.push(seg); placed = true; }
                out.push((a, b, s));
                continue;
            }
            if a < cut { out.push((a, Some(cut), s)); }
            if !placed { out.push(seg); placed = true; }
            if e > resume { out.push((resume, b, s)); }
        }
        if !placed { out.push(seg); }
        segs = out;
    }
    segs
}

// where the inserts start in the recording: after the clip, its replays and the spawn reaction
fn insert_base(cl: &Clip) -> f64 {
    cl.end.saturating_sub(cl.start) as f64 / TICKRATE + replay_secs(cl) + tail_secs(cl)
}

// output windows of the inserts (for the cinema bars)
fn insert_windows(segs: &[(f64, Option<f64>, f64)], cl: &Clip) -> Vec<(f64, f64)> {
    if cl.inserts.is_empty() { return vec![]; }
    let base = insert_base(cl) - 1e-6;
    let mut acc = 0.0;
    let mut out = Vec::new();
    for &(a, b, s) in segs {
        let d = b.map_or(0.0, |b| (b - a) / s);
        if a >= base { out.push((acc, acc + d)); }
        acc += d;
    }
    out
}

const TICKRATE: f64 = 64.0;
const GPU_ENCODERS: [&str; 3] = ["h264_nvenc", "h264_amf", "h264_qsv"];
const DAMAGE_FONT: &str = "C:/Windows/Fonts/arialbd.ttf";

pub(crate) fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW, no console flashing
    }
    let _ = cmd;
}

fn ffmpeg_path(hlae: &str) -> Option<PathBuf> {
    crate::rec::ffmpeg::find(hlae)
}

// Video codec args; q is the target quality on the crf scale (lower is better).
pub(crate) fn codec_args(enc: Option<&str>, q: u32) -> Vec<String> {
    let q = q.to_string();
    let a: Vec<&str> = match enc {
        Some("h264_nvenc") => vec!["-c:v", "h264_nvenc", "-preset", "p5", "-tune", "hq", "-rc", "vbr", "-cq", &q, "-b:v", "0", "-pix_fmt", "yuv420p"],
        Some("h264_amf") => vec!["-c:v", "h264_amf", "-quality", "quality", "-rc", "cqp", "-qp_i", &q, "-qp_p", &q, "-pix_fmt", "yuv420p"],
        Some("h264_qsv") => vec!["-c:v", "h264_qsv", "-preset", "slow", "-global_quality", &q, "-pix_fmt", "nv12"],
        _ => vec!["-c:v", "libx264", "-crf", &q, "-pix_fmt", "yuv420p"],
    };
    a.into_iter().map(String::from).collect()
}

// Tries to encode a couple of frames with each hardware encoder of HLAE's ffmpeg and returns the first
// that works: being listed in `ffmpeg -encoders` doesn't mean the GPU can actually do it.
pub fn detect_gpu_encoder(hlae: String) -> Option<String> {
    let ff = ffmpeg_path(&hlae).filter(|p| p.exists())?;
    GPU_ENCODERS.iter().find(|enc| {
        let mut cmd = Command::new(&ff);
        cmd.args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:s=256x256:d=0.2"])
            .args(codec_args(Some(enc), 23))
            .args(["-f", "null", "-"]);
        no_window(&mut cmd);
        cmd.output().map(|o| o.status.success()).unwrap_or(false)
    }).map(|e| e.to_string())
}

// Slowdown profile around a kill: ramp → slow → ramp.
// (offset from the kill in seconds, speed); speed is 1 outside the window.
const SLOWMO_RAMP: [(f64, f64, f64); 5] = [
    (-0.60, -0.45, 0.75),
    (-0.45, -0.25, 0.50),
    (-0.25, 0.25, 0.35),
    (0.25, 0.45, 0.50),
    (0.45, 0.60, 0.75),
];

// Chorus slowdown, very smooth: cosine braking and acceleration in small steps.
// d is seconds from the chorus start: speed drops to DROP_MIN over 1.2 s before it, holds 0.6 s,
// then recovers over 1.4 s. The clip length math uses the same profile, keep them in sync.
const DROP_MIN: f64 = 0.35;
const DROP_FROM: f64 = -1.2;
const DROP_TO: f64 = 2.0;
const DROP_STEP: f64 = 0.08;
fn drop_speed(d: f64) -> f64 {
    let ease = |x: f64| (1.0 - (std::f64::consts::PI * x).cos()) / 2.0;
    if d < DROP_FROM || d >= DROP_TO { 1.0 }
    else if d < 0.0 { 1.0 - (1.0 - DROP_MIN) * ease((d - DROP_FROM) / -DROP_FROM) }
    else if d < 0.6 { DROP_MIN }
    else { DROP_MIN + (1.0 - DROP_MIN) * ease((d - 0.6) / (DROP_TO - 0.6)) }
}

// Splits the clip timeline into constant-speed segments: (start, end or None till the end, speed).
// kills are kill seconds (SLOWMO_RAMP), drops are chorus starts (smooth drop_speed ramp).
fn slowmo_segments(kills: &[f64], drops: &[f64]) -> Vec<(f64, Option<f64>, f64)> {
    let speed_at = |t: f64| {
        let kill = kills.iter().flat_map(|k| SLOWMO_RAMP.iter().filter(move |(a, b, _)| t >= k + a && t < k + b))
            .map(|r| r.2).fold(1.0, f64::min);
        drops.iter().map(|c| drop_speed(t - c)).fold(kill, f64::min)
    };
    let mut pts: Vec<f64> = vec![0.0];
    for k in kills {
        for (a, b, _) in SLOWMO_RAMP { pts.push((k + a).max(0.0)); pts.push((k + b).max(0.0)); }
    }
    for c in drops {
        let steps = ((DROP_TO - DROP_FROM) / DROP_STEP).round() as i32;
        for s in 0..=steps { pts.push((c + DROP_FROM + s as f64 * DROP_STEP).max(0.0)); }
    }
    pts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    pts.dedup_by(|a, b| (*a - *b).abs() < 1e-3);

    let mut segs: Vec<(f64, Option<f64>, f64)> = Vec::new();
    for (i, &a) in pts.iter().enumerate() {
        let b = pts.get(i + 1).copied();
        let s = match b { Some(b) => speed_at((a + b) / 2.0), None => 1.0 };
        match segs.last_mut() {
            Some(last) if (last.2 - s).abs() < 1e-6 => last.1 = b,
            _ => segs.push((a, b, s)),
        }
    }
    segs
}

// Audio slowdown for a segment. rubberband in percussive mode keeps gunshot attacks and the exact
// length; atempo on short segments doubles shots and loses samples (audio drifted up to 0.7 s), so it's
// only a fallback for ffmpeg without rubberband. atempo takes 0.5..100, hence the chain.
pub(crate) fn stretch(s: f64, rubberband: bool) -> String {
    if rubberband {
        return format!("rubberband=tempo={s}:transients=crisp:detector=percussive:phase=independent:window=short");
    }
    let (mut s, mut parts) = (s, Vec::new());
    while s < 0.5 { parts.push("atempo=0.5".to_string()); s /= 0.5; }
    parts.push(format!("atempo={:.4}", s));
    parts.join(",")
}

// Every clip's audio is 48 kHz stereo. The game records 44.1 kHz, the insert sound is built at 48 kHz, and
// pieces of one moment or reel clips with different rates broke the merge: the audio got gaps and ran
// longer than the video, and the reel froze (its transitions are placed by file length).
const AUDIO_FMT: &str = "aresample=48000,aformat=channel_layouts=stereo";

// Insert audio (48 kHz input). Time stretching made gunfire metallic, so the insert has a bed slowed together
// with the pitch and cut to the lows (the sample count stays, so the length matches the slowed video; the
// rate follows the speed), and over it the real shot at normal speed on the hit: only lows and mids
// (the headshot ding is cut off), more bass and a short echo.
const INSERT_BED: &str = "aresample=48000,lowpass=f=600,volume=1.1";
const INSERT_SHOT: &str = "lowpass=f=1000:p=2,lowpass=f=1400,bass=g=6:f=110,afade=t=out:st=0.18:d=0.12,volume=1.3,aecho=0.8:0.7:110|230:0.3|0.16";

fn has_rubberband(ff: &Path) -> bool {
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(|| {
        let mut cmd = Command::new(ff);
        cmd.args(["-hide_banner", "-filters"]);
        no_window(&mut cmd);
        cmd.output().map(|o| String::from_utf8_lossy(&o.stdout).contains(" rubberband ")).unwrap_or(false)
    })
}

// Post-processing filter graph: blur → damage numbers → slow-mo → target fps. Outputs [v] and [a].
// hud is the ffmpeg input index with HUD frames (ffconcat of transparent PNGs), if any.
// big means the recording is larger than the final frame ("Mega quality", also when rebuilding)
fn post_filter(j: &Job, cl: &Clip, has_audio: bool, rubberband: bool, hud: Option<usize>, big: bool) -> String {
    let at = |tick: u32| (tick as f64 - cl.start as f64) / TICKRATE;
    // Blur before the HUD so its digits don't smear; HUD before slow-mo so it slows down with the video
    let (mut head, mut cur) = (String::new(), "0:v");
    // "Mega quality": the frame was recorded ULTRA_SS times bigger. Lanczos downscaling removes jaggies
    // and averages screen-space effect noise, a light hqdn3d takes off the remaining grain (temporal part
    // kept soft to avoid trails), sharpening happens at the final size
    if j.ultra || big {
        let clean = if j.ultra { ",hqdn3d=1.2:1.2:2.5:2.5,unsharp=5:5:0.45:5:5:0" } else { "" };
        head += &format!("[0:v]scale={}:{}:flags=lanczos{clean}[vu];", j.width, j.height);
        cur = "vu";
    }
    // raw footage can be faster than this render needs (rebuild without the game), so use the real window
    let src_mult = if j.src_fps > 0 { (j.src_fps / j.fps.max(1)).max(1) } else { rec_mult(j) };
    if let Some(len) = j.blur_len.filter(|_| j.blur) {
        let src = if j.src_fps > 0 { j.src_fps } else { j.fps * src_mult };
        let mut at = jumps(cl);
        let end = at.pop().unwrap_or(0.0);
        at.retain(|t| *t < end - 1e-6);
        if let Some(f) = long_blur(cur, if j.blur_short { len / 2.0 } else { len }, src, &at) {
            head += &f;
            cur = "vb";
        }
    } else if let Some(f) = blur_filter(src_mult, j.blur_short).filter(|_| j.blur) {
        head += &format!("[{cur}]{f}[vb];");
        cur = "vb";
    }
    // "Potato": mat_fullbright gives a pale blown-out image (game exposure can't be fixed by commands),
    // so bring back contrast and saturation. Before our own HUD so its colors stay intact
    if j.potato { head += &format!("[{cur}]{POTATO_GRADE}[vp];"); cur = "vp"; }
    if let Some(idx) = hud {
        // no panels while the camera flies outside the player's head
        let on = cl.fly.as_ref().map_or(String::new(), |f| format!(":enable='gte(t,{:.3})'", at(f.to)));
        head += &format!("[{cur}][{idx}:v]overlay=0:0:format=auto{on}[vh];");
        cur = "vh";
    }
    let mut chain: Vec<String> = Vec::new();

    if j.damage && Path::new(DAMAGE_FONT).exists() {
        let font = DAMAGE_FONT.replacen(':', "\\:", 1);
        for (i, h) in cl.hits.iter().enumerate() {
            let t0 = at(h.tick);
            if t0 < 0.0 { continue; }
            let (t1, tf) = (t0 + 0.75, t0 + 0.5);
            let xo = [0.035, 0.055, 0.045][i % 3];
            let color = if h.head { "0xF5C518" } else { "white" };
            chain.push(format!(
                "drawtext=fontfile='{font}':text='{dmg}':fontsize=h/16:fontcolor={color}:borderw=3:bordercolor=black@0.85\
                 :x=w/2+w*{xo}:y=h/2-h*0.05-(t-{t0:.3})*h*0.12\
                 :enable='between(t,{t0:.3},{t1:.3})':alpha='if(lt(t,{tf:.3}),1,({t1:.3}-t)/0.25)'",
                dmg = h.dmg
            ));
        }
    }

    let segs = clip_segs(j, cl);
    let fps = format!("fps={}", j.fps);

    if segs.len() == 1 {
        chain.push(fps);
        let mut g = format!("{head}[{cur}]{}[v]", chain.join(","));
        if has_audio { g += &format!(";[1:a]{AUDIO_FMT}[a]"); }
        return g;
    }

    let n = segs.len();
    let range = |a: f64, b: Option<f64>| match b {
        Some(b) => format!("start={a:.3}:end={b:.3}"),
        None => format!("start={a:.3}"),
    };
    chain.push(format!("split={n}{}", (0..n).map(|i| format!("[s{i}]")).collect::<String>()));
    let mut g = format!("{head}[{cur}]{};", chain.join(","));
    // inserts come from the end of the recording; in output order they follow the kill order
    let ins_from = if cl.inserts.is_empty() { f64::INFINITY } else { insert_base(cl) - 1e-6 };
    let mut ins_sorted: Vec<&Insert> = cl.inserts.iter().collect();
    ins_sorted.sort_by_key(|x| x.kill);
    let n_ins = segs.iter().filter(|x| x.0 >= ins_from).count();
    if has_audio {
        g += &format!("[1:a]{AUDIO_FMT},asplit={}{}{};", n + n_ins,
            (0..n).map(|i| format!("[r{i}]")).collect::<String>(), (0..n_ins).map(|i| format!("[q{i}]")).collect::<String>());
    }
    let mut concat_in = String::new();
    let mut m = 0;
    for (i, &(a, b, s)) in segs.iter().enumerate() {
        g += &format!("[s{i}]trim={},setpts=(PTS-STARTPTS)/{s}[v{i}];", range(a, b));
        concat_in += &format!("[v{i}]");
        if !has_audio { continue; }
        if a >= ins_from {
            // insert: a muffled slowed-down bed and the real shot at normal speed right on the hit
            let k = ins_sorted.get(m).map_or(0.344, |x| x.kill.saturating_sub(x.from) as f64 / TICKRATE);
            let (sa, delay) = (a + k - 0.07, ((k - 0.07) / s * 1000.0).max(0.0).round() as u32);
            let rate = 48000.0 * s;
            g += &format!(
                "[r{i}]atrim={},asetpts=PTS-STARTPTS,asetrate={rate:.0},{INSERT_BED}[bd{i}];[q{m}]atrim=start={sa:.3}:end={:.3},asetpts=PTS-STARTPTS,{INSERT_SHOT},adelay=delays={delay}:all=1[sh{i}];\
                 [bd{i}][sh{i}]amix=inputs=2:duration=first:normalize=0[a{i}];",
                range(a, b), sa + 0.3
            );
            m += 1;
        } else {
            let fx = if (s - 1.0).abs() > 1e-4 { format!(",{}", stretch(s, rubberband)) } else { String::new() };
            g += &format!("[r{i}]atrim={},asetpts=PTS-STARTPTS{fx}[a{i}];", range(a, b));
        }
        concat_in += &format!("[a{i}]");
    }
    if has_audio && n_ins > 0 {
        // whooshes: a rising one into every insert and a short falling one back out of it
        let wins = insert_windows(&segs, cl);
        g += &format!("{concat_in}concat=n={n}:v=1:a=1[vc][ac];[vc]{fps}[v];");
        let mut mix = String::from("[ac]");
        for (w, &(w0, w1)) in wins.iter().enumerate() {
            let d_in = ((w0 - 0.42).max(0.0) * 1000.0).round() as u32;
            let d_out = ((w1 - 0.03).max(0.0) * 1000.0).round() as u32;
            g += &format!(
                "anoisesrc=d=0.42:c=pink:r=48000:a=0.6,highpass=f=250,lowpass=f=3500,afade=t=in:d=0.38:curve=exp,afade=t=out:st=0.38:d=0.04,\
                 aformat=channel_layouts=stereo,volume=0.9,adelay=delays={d_in}:all=1[wi{w}];\
                 anoisesrc=d=0.32:c=pink:r=48000:a=0.6,highpass=f=250,lowpass=f=3000,afade=t=in:d=0.03,afade=t=out:st=0.03:d=0.29:curve=exp,\
                 aformat=channel_layouts=stereo,volume=0.7,adelay=delays={d_out}:all=1[wo{w}];"
            );
            mix += &format!("[wi{w}][wo{w}]");
        }
        g += &format!("{mix}amix=inputs={}:duration=first:normalize=0,alimiter=limit=0.95:level=disabled[a]", 1 + 2 * wins.len());
    } else if has_audio {
        g += &format!("{concat_in}concat=n={n}:v=1:a=1[vc][a];[vc]{fps}[v]");
    } else {
        g += &format!("{concat_in}concat=n={n}:v=1:a=0[vc];[vc]{fps}[v]");
    }
    g
}

// The parser folder in the installed app's resources: own node.exe, parsing scripts and demoparser2.
// Set on startup (lib.rs). Without it we're running from source: system node and the project's scripts/.
static PARSER_DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn set_parser_dir(dir: PathBuf) {
    let _ = PARSER_DIR.set(dir);
}

fn node_command(script: &str) -> (Command, PathBuf) {
    // In a dev build the resources are a stale copy from an old installer build (target/debug/parser)
    // that doesn't get scripts/ edits, so use the project's scripts and the system node
    if let (false, Some(dir)) = (cfg!(debug_assertions), PARSER_DIR.get()) {
        let s = dir.join("scripts").join(script);
        if s.exists() {
            let node = dir.join("node.exe");
            let cmd = if node.exists() { Command::new(node) } else { Command::new("node") };
            return (cmd, s);
        }
    }
    (Command::new("node"), Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("scripts").join(script))
}

// The app's node.exe (bundled in the installed app, system one in debug), for scripts outside scripts/
pub(crate) fn node_exe() -> Command {
    if let (false, Some(dir)) = (cfg!(debug_assertions), PARSER_DIR.get()) {
        let node = dir.join("node.exe");
        if node.exists() { return Command::new(node); }
    }
    Command::new("node")
}

pub(crate) fn run_node(script: &str, args: &[&str]) -> Result<String, String> {
    let (mut cmd, script) = node_command(script);
    cmd.arg(script).args(args);
    no_window(&mut cmd);
    let out = cmd.output().map_err(|e| t!("Couldn't start node: {e}", e))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

// Player state per clip tick for the "match" HUD and keys (scripts/hud.cjs).
// ranges is JSON [[start,end],...]; mode is "hud", "keys" or "hud,keys"
pub fn parse_hud(path: String, steamid: String, ranges: String, mode: Option<String>) -> Result<String, String> {
    let mode = mode.unwrap_or_else(|| "hud".into());
    run_node("hud.cjs", &[&path, &steamid, &ranges, &mode])
}

// Player position around kills and the game time offset, for the camera fly-around (scripts/cine.cjs)
pub fn parse_cine(path: String, steamid: String, kills: String) -> Result<String, String> {
    run_node("cine.cjs", &[&path, &steamid, &kills])
}

// Match dossier: score, server and player stats for the Demo and Archive tabs (scripts/info.cjs)
pub fn demo_info(path: String) -> Result<String, String> {
    run_node("info.cjs", &[&path])
}

// Current FACEIT level and elo of players by steamid. The FACEIT Data API doesn't answer without a key,
// the user gets one at developers.faceit.com. Players without a FACEIT account are just skipped.
pub fn faceit_levels(key: String, steamids: Vec<String>) -> Result<HashMap<String, (u64, u64)>, String> {
    let mut out = HashMap::new();
    for id in steamids {
        let url = format!("https://open.faceit.com/data/v4/players?game=cs2&game_player_id={id}");
        match ureq::get(&url).header("Authorization", &format!("Bearer {}", key.trim())).call() {
            Ok(mut r) => {
                let v: serde_json::Value = serde_json::from_str(&r.body_mut().read_to_string().map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
                let g = &v["games"]["cs2"];
                if let (Some(l), Some(e)) = (g["skill_level"].as_u64(), g["faceit_elo"].as_u64()) { out.insert(id, (l, e)); }
            }
            Err(ureq::Error::StatusCode(401 | 403)) => return Err(t!("FACEIT rejected the API key").into()),
                Err(_) => {} // 404: the player has no FACEIT
        }
    }
    Ok(out)
}

// Player view angles per clip tick, for lyrics pinned in the world (scripts/cam.cjs).
pub fn parse_cam(path: String, steamid: String, ranges: String, victims: Option<String>) -> Result<String, String> {
    // victims are per-clip victims (target frame in the Night preset); then eye and target positions too
    match victims {
        Some(v) => run_node("cam.cjs", &[&path, &steamid, &ranges, &v]),
        None => run_node("cam.cjs", &[&path, &steamid, &ranges]),
    }
}


fn percent_decode(s: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).map_err(|e| e.to_string())?;
            out.push(u8::from_str_radix(hex, 16).map_err(|e| e.to_string())?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|e| e.to_string())
}

// Demo parsing via Node + native @laihoe/demoparser2 (the current CS2 parser).
// The installed app has its own Node (parser folder in resources), from source it's the system one.
pub fn parse_demo(path: String) -> Result<String, String> {
    run_node("parse.cjs", &[&path])
}

// Returns (startup cfg with settings, cfg that does the recording). The second runs on F10 inside the loaded demo.
// cfg_dir is the game's cfg folder; camera path XMLs go there too (mirv_campath load wants a full path)
fn build_cfg(j: &Job, rec_fps: u32, work: &Path, cfg_dir: &Path) -> (String, String, Vec<(String, String)>) {
    let mut c = String::new();
    // Our own HLAE ffmpeg settings. If HLAE has no ffmpeg\bin\ffmpeg.exe, the ffmpeg path (from HLAE's
    // ffmpeg.ini or our copy) is passed explicitly, see ffmpeg.rs. Final quality (crf) is set
    // during post-processing.
    let exe = crate::rec::ffmpeg::for_hlae(&j.hlae);
    c += "mirv_streams record screen enabled 1\n";
    // Intermediate recording on the GPU if there is one. q=18 is visually lossless; q=14 at 360 fps gave
    // ~1 Gbit/s (6.7 GB for a 50-second clip). Without a GPU, like the built-in afxFfmpegYuv420p.
    let screen_out = match j.gpu_encoder.as_deref() {
        Some(enc) => format!("{} {{QUOTE}}{{AFX_STREAM_PATH}}\\video.mp4{{QUOTE}}", codec_args(Some(enc), 18).join(" ")),
        None => "-c:v libx264 -pix_fmt yuv420p -preset slow -crf 22 {QUOTE}{AFX_STREAM_PATH}\\video.mp4{QUOTE}".to_string(),
    };
    c += &crate::rec::ffmpeg::hlae_setting("cfrec", &screen_out, exe.as_deref());
    c += "mirv_streams record screen settings cfrec\n";
    // night look: the hands-with-weapon mask as a separate HLAE stream (cfvm\video.mp4 in the take folder,
    // grayscale). The sky is swapped in the game itself (mirv_sky material, see sky.rs), no depth stream needed.
    if j.clips.iter().any(|c| c.night) {
        c += &crate::rec::ffmpeg::hlae_setting("cfgray", "-vf format=gray -c:v libx264 -preset veryfast -crf 16 -pix_fmt yuv420p {QUOTE}{AFX_STREAM_PATH}\\video.mp4{QUOTE}", exe.as_deref());
        c += "mirv_streams add viewModelMatte cfvm\nmirv_streams edit cfvm settings cfgray\n";
    }
    // lyrics in the map and the new light need the picture without the interface, the depth and the camera
    if !j.words.is_empty() || !j.lights.is_empty() {
        let video = match j.gpu_encoder.as_deref() {
            Some(enc) => codec_args(Some(enc), 18),
            None => ["-c:v", "libx264", "-preset", "superfast", "-crf", "18", "-pix_fmt", "yuv420p"].map(String::from).to_vec(),
        };
        c += &crate::mapwords::streams(&|name, out| crate::rec::ffmpeg::hlae_setting(name, out, exe.as_deref()), &video);
    }
    c += &format!("mirv_streams record fps {}\n", rec_fps);
    // HLAE writes raw take folders (video.mp4 + audio.wav) to a temp folder; only finished clips land in out
    c += &format!("mirv_streams record name \"{}\"\n", work.to_string_lossy().replace('\\', "/"));
    c += &format!("mirv_fov {}\n", j.fov);
    // ReShade effects (the HLAE addon enables them itself when ReShade is loaded, explicit to be safe)
    if j.reshade { c += "mirv_reshade enabled 1\n"; }
    c += &format!(
        "viewmodel_fov {}\nviewmodel_offset_x {}\nviewmodel_offset_y {}\nviewmodel_offset_z {}\n",
        j.vm_fov, j.vm_x, j.vm_y, j.vm_z
    );
    // keep recording when the game isn't focused (you can go to the browser): unfocused CS2 by default
    // sleeps between frames and mutes audio, so recording would crawl and audio.wav would be silent
    c += "engine_no_focus_sleep 0\nsnd_mute_losefocus 0\n";
    // The start key is armed only once the demo really plays: pressed during loading, clipforge_run would
    // put the schedule in before the demo and its seek would go nowhere. mirv_cmd fires at demo ticks,
    // so tick ARM_TICK means the demo is loaded and running. Until then the key only prints a hint.
    c += &format!("bind {} \"exec {ARM_WAIT}\"\n", j.start_key);
    c += &format!("mirv_cmd clear\nmirv_cmd addAtTick {ARM_TICK} \"exec {ARM}\"\n");

        // whose voice chat is audible; the same command pair brings voices back after a victim POV replay
    let voice = format!("tv_listen_voice_indices_h {}\ntv_listen_voice_indices {}\n", j.voice_indices_high, j.voice_indices);
    c += &voice;
    if j.pixel.hud { c += crate::rec::pixel::HUD_CMDS; }

    let head = std::mem::take(&mut c);
    // Then clipforge_run.cfg, which runs on F10 inside the loaded demo.
    // First it takes the key away: a second press would add every clip's schedule again and seek back,
    // and the clips would record twice over each other. mirv_cmd clear drops the arm event, so seeking
    // back past ARM_TICK doesn't give the key back either.
    c += &format!("bind {} \"exec {ARM_BUSY}\"\nmirv_cmd clear\n", j.start_key);
    // Settings needed after every demo load (the game opens the job's next demos by itself,
    // see cf_<i>_load below)
    let mut per_demo = format!("spec_show_xray {}\n", j.xray as u8);
        // with our own HUD the game HUD is hidden too: the killfeed stays, the rest is drawn over the video
    per_demo += &format!("cl_draw_only_deathnotices {}\n", (j.hud == "killfeed" || j.hud == "match") as u8);
        // "As in game": the HUD of whoever we spectate, as they saw it. Off and on again after every
        // playdemo: "true" does nothing while already on, and the new map brings the spectator panel back.
        // Parts without 16384: the hook would force voice chat to the watched player's team every frame,
        // over the voice chosen in the app (res/pov/README.md). 16: the plates of whoever is talking
    if j.hud == "game" {
        per_demo += &format!("mirv_pov_parts {}\nmirv_pov false\nmirv_pov true\n", if j.voice_hud { 16383 } else { 16383 - 16 });
    }
    // demoui is a toggle: the panel is open when the demo starts, one command closes it.
    if j.hide_demo_ui { per_demo += "demoui\n"; }
    c += &per_demo;
    // Several demos in one job (an edit): clips run demo after demo. The end of a demo's last clip
    // clears the schedule, sets up the next demo's clip schedule and opens it (playdemo), so CS2
    // doesn't restart and F10 is only needed in the first demo. mirv_cmd survives the demo switch.
    let n = j.clips.len();
    let demo_of = |i: usize| j.clips[i].demo.as_deref().unwrap_or(&j.demo);
        // index right after the last clip of the same demo
    let group_end = |i: usize| (i..n).find(|&k| k + 1 >= n || demo_of(k + 1) != demo_of(i)).map_or(n, |k| k + 1);
    let mut files: Vec<(String, String)> = vec![
        (ARM_WAIT.into(), "echo \"FragLight: the demo is still loading, press the key once it plays\"\n".into()),
        (ARM.into(), format!("bind {} \"exec clipforge_run\"\n", j.start_key)),
        (ARM_BUSY.into(), "echo \"FragLight: recording has already started\"\n".into()),
    ];
        // each clip's schedule separately, and the game only ever has the current clip's one: moments of two
        // players in one round overlap, and another clip's start or end would fire in the middle of this recording
    let mut sched: Vec<String> = Vec::new();
    let mut marks: HashSet<u32> = HashSet::new();
    for (i, cl) in j.clips.iter().enumerate() {
        let mut c = String::new();
        let mut sky_on = if cl.night { format!("mirv_sky material \"{}\"\n", crate::rec::sky::SKY_MATERIAL) } else { String::new() };
        // HUD set explicitly at every clip start: CS2 remembers these settings between launches, and after
        // a clean intro (or a previous render in another mode) some demos lost their HUD
        sky_on += &format!("cl_drawhud {}\ncl_draw_only_deathnotices {}\n", (!cl.clean && cl.fly.is_none()) as u8, (j.hud == "killfeed" || j.hud == "match") as u8);
        // the clip's own voice chat: set at clip start, and the replay mutes and restores exactly this one
        let voice = match cl.voice {
            Some((lo, hi)) => format!("tv_listen_voice_indices_h {hi}\ntv_listen_voice_indices {lo}\n"),
            None => voice.clone(),
        };
        if cl.voice.is_some() { sky_on += &voice; }
        if j.pixel.hud && !cl.clean {
            sky_on += crate::rec::pixel::HUD_CMDS;
            // demoui steps through three states and may come before the game has set the first one,
            // so the pixel HUD itself keeps the demo panel away while this is 0
            if j.hide_demo_ui { sky_on += "demo_ui_mode 0\n"; }
        }
            // at every clip start: cheat cvars get reset after playdemo of the next demo
        if j.potato { sky_on += POTATO_CMDS; }
        files.push((
            format!("cf_{}_s", i),
            format!("{sky_on}spec_player {}\nmirv_streams record start\n", cl.slot),
        ));
        // third-person inserts go last in the recording (after replays and the spawn reaction)
        let fin = if cl.inserts.is_empty() { format!("cf_{i}_e") } else { format!("cf_{i}_ins0") };
        let mut end = String::from("mirv_streams record end\n");
        if cl.night { end += "mirv_sky material default\n"; }
        end += "cl_drawhud 1\n";
        let reps = replays(cl);
        // the replay ran without voice chat, voices come back for the next clip
        let mute_reps = !reps.is_empty() && !j.replay_voice;
        if mute_reps { end += &voice; }
        if cl.over.is_some() { end += "cl_demo_predict 1\n"; }
        let last_in_demo = group_end(i) == i + 1;
        if !last_in_demo {
        // this clip's schedule is done, the next clip gets its own
            end += &format!("mirv_cmd clear\nexec cf_{i}_next\n");
        }
        if let Some(nx) = j.clips.get(i + 1) {
            if last_in_demo {
                end += &format!("mirv_cmd clear\nexec cf_{}_load\nplaydemo \"{}\"\n", i + 1, demo_of(i + 1).replace('\\', "/"));
            } else {
                end += &format!("demo_gototick {}\n", nx.start.saturating_sub(64));
            }
        }
        // the last clip is recorded: bring the demo panel back while the game stays open for the assembly
        if i + 1 == n && j.hide_demo_ui {
            if j.pixel.hud { end += "demo_ui_mode 2\n"; }
            end += "demoui\n";
        }
        files.push((format!("cf_{}_e", i), end));
        // the camera is on its path a bit before the recording: the game's exposure settles
        if let Some(f) = &cl.fly {
            let path = cfg_dir.join(format!("cf_{i}_fly.xml"));
            files.push((format!("cf_{i}_fly.xml"), f.xml.clone()));
            files.push((format!("cf_{i}_fly_on"), format!(
                "{}spec_player {}\nsv_cheats 1\ncl_drawhud 0\nr_drawviewmodel 0\nspec_show_xray 0\nmirv_campath clear\nmirv_campath load \"{}\"\nmirv_campath enabled 1\n",
                if j.hud == "game" { "mirv_pov false\n" } else { "" }, cl.slot, path.to_string_lossy().replace('\\', "/")
            )));
            files.push((format!("cf_{i}_fly_off"), format!(
                "mirv_campath enabled 0\nmirv_campath clear\nr_drawviewmodel 1\n{}cl_drawhud {}\nspec_show_xray {}\n", if j.hud == "game" { "mirv_pov true\n" } else { "" }, (!cl.clean) as u8, j.xray as u8
            )));
            c += &format!("mirv_cmd addAtTick {} \"exec cf_{i}_fly_on\"\n", cl.start.saturating_sub(crate::flyin::EARLY as u32));
            c += &format!("mirv_cmd addAtTick {} \"exec cf_{i}_fly_off\"\n", f.to);
        }
        c += &format!("mirv_cmd addAtTick {} \"exec cf_{}_s\"\n", cl.start, i);
        // after the clip and replays comes the spawn reaction (if any), then the recording ends
        let after = if cl.tail.is_some() { format!("cf_{i}_tail") } else { fin.clone() };
        // end of clip: move on right away, or do the victim POV replay first
        let end_cmd = if reps.is_empty() { after.clone() } else { format!("cf_{i}_rep0") };
        c += &format!("mirv_cmd addAtTick {} \"exec {end_cmd}\"\n", cl.end);
        // progress marks: every half second of demo the game runs an empty cfg "cfp_<tick>".
        // console.log (-condebug) gets "execing cfp_<tick>" (echo output doesn't go there), and we
        // read the last one, so the recording percentage moves exactly at demo speed
        for t in (cl.start..cl.end).step_by(32) {
            c += &format!("mirv_cmd addAtTick {t} \"exec {PROGRESS_MARK}{t}\"\n");
            if marks.insert(t) { files.push((format!("{PROGRESS_MARK}{t}"), String::new())); }
        }
        // replays: recording continues and the demo seeks to each kill ~1.2 s before it in turn,
        // showing it through the victim's eyes until they die; after the last one the clip ends normally
        for (r, &(from, to, v)) in reps.iter().enumerate() {
            let next = if r + 1 < reps.len() { format!("cf_{i}_rep{}", r + 1) } else { after.clone() };
                // seeking resets who the camera follows: spec_player before demo_gototick got lost and the
                // replay went back to our eyes. So switch on the replay ticks, right away and once more to be sure.
            files.push((format!("cf_{i}_vic{r}"), format!("spec_player {v}\n")));
                // no voice chat during the replay: it would replay after seeking, over someone else's view
            let mute = if mute_reps { "tv_listen_voice_indices 0\ntv_listen_voice_indices_h 0\n" } else { "" };
                // TrueView (the game replaying the player's own input) loses its clock once the match is over:
                // the view jumps between two places every frame. Off for a replay that runs past that moment
            let calm = if cl.over.is_some_and(|o| to > o) { "cl_demo_predict 0\n" } else { "" };
            files.push((format!("cf_{i}_rep{r}"), format!(
                "{mute}{calm}mirv_cmd clear\nmirv_cmd addAtTick {} \"exec cf_{i}_vic{r}\"\nmirv_cmd addAtTick {} \"exec cf_{i}_vic{r}\"\nmirv_cmd addAtTick {to} \"exec {next}\"\nspec_player {v}\ndemo_gototick {from}\n",
                from + 1, from + 8
            )));
        }
        if let Some(t) = &cl.tail {
        // post-round reaction: seek to spawn, camera on the player (seeking resets the follow target like
        // in a replay, so switch on the piece's ticks too), voices audible again
            files.push((format!("cf_{i}_tsp"), format!("spec_player {}\n", cl.slot)));
            let unmute = if mute_reps { voice.as_str() } else { "" };
            let mut tc = format!("{unmute}mirv_cmd clear\nmirv_cmd addAtTick {} \"exec cf_{i}_tsp\"\nmirv_cmd addAtTick {} \"exec cf_{i}_tsp\"\n", t.from + 1, t.from + 8);
            let mut off = String::new();
            if let Some(xml) = &t.xml {
                let path = cfg_dir.join(format!("cf_{i}_tail.xml"));
                files.push((format!("cf_{i}_tail.xml"), xml.clone()));
                files.push((format!("cf_{i}_tail_on"), format!(
                    "sv_cheats 1\ncl_drawhud 0\nr_drawviewmodel 0\nmirv_campath clear\nmirv_campath load \"{}\"\nmirv_campath enabled 1\n",
                    path.to_string_lossy().replace('\\', "/")
                )));
                tc += &format!("mirv_cmd addAtTick {} \"exec cf_{i}_tail_on\"\n", t.from + 2);
                off += "mirv_campath enabled 0\nmirv_campath clear\nr_drawviewmodel 1\n";
            }
            files.push((format!("cf_{i}_tail_off"), format!("{off}exec {fin}\n")));
            tc += &format!("mirv_cmd addAtTick {} \"exec cf_{i}_tail_off\"\nspec_player {}\ndemo_gototick {}\n", t.to, cl.slot, t.from);
            files.push((format!("cf_{i}_tail"), tc));
        }
        // inserts: seek to just before the kill with the camera path on (HUD, hand weapon and voices off),
        // record until the end of the window, then the next insert or the clip end
        for (r, ins) in cl.inserts.iter().enumerate() {
            let path = cfg_dir.join(format!("cf_{i}_ins{r}.xml"));
            files.push((format!("cf_{i}_ins{r}.xml"), ins.xml.clone()));
            files.push((format!("cf_{i}_ins{r}"), format!(
                "mirv_cmd clear\ntv_listen_voice_indices 0\ntv_listen_voice_indices_h 0\nsv_cheats 1\ncl_drawhud 0\nr_drawviewmodel 0\nspec_show_xray 0\n\
                 mirv_campath clear\nmirv_campath load \"{}\"\nmirv_campath enabled 1\nmirv_cmd addAtTick {} \"exec cf_{i}_ins{r}_x\"\ndemo_gototick {}\n",
                path.to_string_lossy().replace('\\', "/"), ins.to, ins.from.saturating_sub(INSERT_LEAD)
            )));
            let next = if r + 1 < cl.inserts.len() {
                format!("exec cf_{i}_ins{}\n", r + 1)
            } else {
                format!("{voice}spec_show_xray {}\nexec cf_{i}_e\n", j.xray as u8)
            };
            files.push((format!("cf_{i}_ins{r}_x"), format!("mirv_campath enabled 0\nmirv_campath clear\nr_drawviewmodel 1\ncl_drawhud 1\n{next}")));
        }
        if let Some(cn) = &cl.cine {
            // fly-around: HLAE camera path; HUD and the weapon in hand are hidden meanwhile
            if let (Some(xml), Some(end)) = (&cn.orbit_xml, cn.orbit_end) {
                let path = cfg_dir.join(format!("cf_{i}_orbit.xml"));
                files.push((format!("cf_{i}_orbit.xml"), xml.clone()));
                files.push((format!("cf_{i}_orbit_on"), format!(
                    "sv_cheats 1\ncl_drawhud 0\nr_drawviewmodel 0\nmirv_campath clear\nmirv_campath load \"{}\"\nmirv_campath enabled 1\n",
                    path.to_string_lossy().replace('\\', "/")
                )));
                files.push((format!("cf_{i}_orbit_off"), "mirv_campath enabled 0\nmirv_campath clear\ncl_drawhud 1\nr_drawviewmodel 1\n".into()));
                c += &format!("mirv_cmd addAtTick {} \"exec cf_{i}_orbit_on\"\n", cn.kill + 6);
                c += &format!("mirv_cmd addAtTick {} \"exec cf_{i}_orbit_off\"\n", end.min(cl.end.saturating_sub(2)));
            }
        }
        sched.push(c);
    }
    for i in 0..sched.len() {
        // the schedule of the next clip in the same demo, set at the end of this one
        if group_end(i) > i + 1 {
            files.push((format!("cf_{i}_next"), sched[i + 1].clone()));
        }
            // the first clip of the next demo: its schedule and, once the demo starts playing, settings and
            // a seek to the clip (right after playdemo there's nothing to seek yet)
        if i > 0 && demo_of(i) != demo_of(i - 1) {
            let mut go = per_demo.clone();
            if j.clips[i].start > 200 { go += &format!("demo_gototick {}\n", j.clips[i].start - 64); }
            files.push((format!("cf_{i}_go"), go));
            files.push((format!("cf_{i}_load"), format!("{}mirv_cmd addAtTick 96 \"exec cf_{i}_go\"\n", sched[i])));
        }
    }
    // first the first clip's schedule, then the seek to it
    if let Some(first) = sched.first() { c += first; }
    if let Some(f) = j.clips.first() {
        c += &format!("demo_gototick {}\n", f.start.saturating_sub(64));
    }
    (head, c, files)
}

// Copies of the demos made for the render (job.rs): skins.dem, or skins_<n>.dem when there are several
fn remove_copies(work: &Path) {
    for f in fs::read_dir(work).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if name.starts_with("skins") && name.contains(".dem") {
            let _ = fs::remove_file(f.path());
        }
    }
}

// How many ticks the replay runs after the victim dies (~0.75 s): you see them fall instead of a cut on the shot.
// Clip length is computed with this REPLAY_TAIL too.
pub(crate) const REPLAY_TAIL: u32 = 48;
// and how many before the kill it starts
pub(crate) const REPLAY_LEAD: u32 = 77;

// Kill replays through victims' eyes, in order: (tick we seek from, tick it ends, victim slot).
// Each starts ~1.2 s before the kill and runs REPLAY_TAIL past it. The old format (last kill only) works too.
fn replays(cl: &Clip) -> Vec<(u32, u32, u8)> {
    let Some(cn) = cl.cine.as_ref() else { return vec![] };
    let list: Vec<(u32, u8)> = if !cn.victims.is_empty() {
        cn.victims.iter().map(|v| (v.kill, v.slot)).collect()
    } else {
        cn.victim_slot.map(|s| vec![(cn.kill, s)]).unwrap_or_default()
    };
    list.into_iter().map(|(k, s)| (k.saturating_sub(REPLAY_LEAD).max(cl.start), k + REPLAY_TAIL, s)).collect()
}

fn replay_secs(cl: &Clip) -> f64 {
    replays(cl).iter().map(|(a, b, _)| b.saturating_sub(*a) as f64 / TICKRATE).sum()
}

// post-round reaction, seconds (recorded after the replays)
fn tail_secs(cl: &Clip) -> f64 {
    cl.tail.as_ref().map_or(0.0, |t| t.to.saturating_sub(t.from) as f64 / TICKRATE)
}

// Only HLAE take folders: the hud_N folders with HUD frames next to them aren't clips
fn takes(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|r| r.filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("take")))
            .collect())
        .unwrap_or_default();
    v.sort();
    v
}

pub(crate) fn process_running(image: &str) -> bool {
    let mut cmd = Command::new("tasklist");
    cmd.args(["/FI", &format!("IMAGENAME eq {image}"), "/NH", "/FO", "CSV"]);
    no_window(&mut cmd);
    cmd.output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains(&image.to_lowercase()))
        .unwrap_or(false)
}

const PROGRESS_MARK: &str = "cfp_";

// Start key states (see build_cfg): before the demo plays the key only prints a hint (ARM_WAIT), at demo
// tick ARM_TICK it gets bound to clipforge_run (ARM), and the first press rebinds it to ARM_BUSY.
// "execing clipforge_arm" in console.log tells the hint that the key works now.
const ARM_TICK: u32 = 96;
const ARM_WAIT: &str = "clipforge_loading";
const ARM: &str = "clipforge_arm";
const ARM_BUSY: &str = "clipforge_busy";

// The demo has loaded and the start key is armed
fn start_key_armed(tail: &str) -> bool {
    tail.contains(&format!("execing {ARM}"))
}

// Tail of the game's console.log (no need to read it all, it grows the whole session)
fn log_tail(log: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = fs::File::open(log).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(64 * 1024))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

// Last progress mark: "execing cfp_<tick>"
fn last_progress_tick(tail: &str) -> Option<u32> {
    let i = tail.rfind(&format!("execing {PROGRESS_MARK}"))?;
    let rest = &tail[i + "execing ".len() + PROGRESS_MARK.len()..];
    rest.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
}

// The last clip is recorded: its end cfg has already run (only video assembly is left)
fn recording_finished(tail: &str, total: usize) -> bool {
    total > 0 && tail.contains(&format!("execing cf_{}_e", total - 1))
}

// Recorded fraction: clips are recorded in order and the mark's tick shows where recording is
fn recorded_fraction(clips: &[Clip], tick: Option<u32>, takes_done: usize) -> f64 {
    let total: u64 = clips.iter().map(|c| c.end.saturating_sub(c.start) as u64).sum();
    if total == 0 { return 0.0; }
    let done: u64 = clips.iter().enumerate().map(|(i, c)| {
        let len = c.end.saturating_sub(c.start) as u64;
        if i < takes_done.saturating_sub(1) { return len; } // the next recording exists, so this one is complete
        // don't count past the current one: clips of another demo have the same ticks
        if i > takes_done.saturating_sub(1) { return 0; }
        (clip_fraction(c, tick) * len as f64).round() as u64
    }).sum();
    done as f64 / total as f64
}

// The same for the clip that is being recorded
fn clip_fraction(c: &Clip, tick: Option<u32>) -> f64 {
    let len = c.end.saturating_sub(c.start).max(1) as f64;
    tick.map_or(0.0, |t| (t.saturating_sub(c.start) as f64 / len).min(1.0))
}

// Closes CS2 and waits until the process is really gone (up to ~15 s)
fn kill_cs2() -> bool {
    if !process_running("cs2.exe") { return true; }
    let mut cmd = Command::new("taskkill");
    cmd.args(["/IM", "cs2.exe", "/F"]);
    no_window(&mut cmd);
    let _ = cmd.status();
    for _ in 0..30 {
        if !process_running("cs2.exe") { return true; }
        thread::sleep(Duration::from_millis(500));
    }
    false
}

// What the recording changed on the player's side: video settings, screen mode, HUD settings
fn restore_settings() {
    crate::rec::reshade::restore_video();
    crate::rec::display::restore();
    crate::rec::pixel::restore_convars();
}

// Stop request from the "Stop" button; the render loop checks it every second
static CANCEL: AtomicBool = AtomicBool::new(false);

pub fn cs2_running() -> bool {
    process_running("cs2.exe")
}

// HLAE won't start a second CS2 ("already running"), so close the old one before rendering
pub fn close_cs2() -> Result<(), String> {
    if kill_cs2() { Ok(()) } else { Err(t!("couldn't close CS2").into()) }
}

pub fn cancel_render() {
    CANCEL.store(true, Ordering::SeqCst);
}

// Take folder files unchanged for 5 checks in a row (~5 s) means HLAE finished writing
// No video in the take folder (or an empty file): the recording encoder didn't start, only audio is written
fn video_missing(d: &Path) -> bool {
    fs::metadata(d.join("video.mp4")).map_or(true, |m| m.len() < 16 * 1024)
}

// What to say when the video wasn't recorded. enc_err is the cause from the recording ffmpeg log (crash.rs)
fn no_video_msg(j: &Job, enc_err: Option<String>) -> String {
    let enc = j.gpu_encoder.as_deref().unwrap_or("libx264");
    let why = enc_err.unwrap_or_else(|| t!("the {enc} encoder didn't start inside the game", enc));
    let fix = if j.gpu_encoder.is_some() {
        t!("Set the final video to 60 fps or lower the smoothness, turn off Max quality. If that doesn't help, turn off \"Encode on GPU\": recording goes to the CPU, slower but without using video memory")
    } else {
        t!("Set the final video to 60 fps or lower the smoothness and reinstall HLAE in Settings")
    };
    t!("Video wasn't recorded, only audio: {why}. {fix}", why, fix)
}

fn settled(d: &Path, sizes: &mut HashMap<PathBuf, (u64, u32)>) -> bool {
    let size: u64 = ["video.mp4", "audio.wav"].iter()
        .map(|f| d.join(f)).chain([crate::mapwords::CLEAN, crate::mapwords::DEPTH].iter().filter_map(|s| stream_file(d, s)))
        .filter_map(|f| fs::metadata(f).ok()).map(|m| m.len()).sum();
    let e = sizes.entry(d.to_path_buf()).or_insert((u64::MAX, 0));
    if size > 0 && size == e.0 { e.1 += 1 } else { *e = (size, 0) }
    e.1 >= 5
}

// Finished clip length: recording from start to end plus the slow-mo stretch
fn out_duration(j: &Job, cl: &Clip) -> f64 {
    if !cl.speed.is_empty() {
        let all = insert_base(cl);
        return clip_segs(j, cl).iter().map(|&(a, b, s)| (b.unwrap_or(all) - a) / s).sum();
    }
    if !cl.inserts.is_empty() {
        return clip_segs(j, cl).iter().map(|&(a, b, s)| b.map_or(0.0, |b| (b - a) / s)).sum();
    }
    // the victim POV replay is appended to the end of the clip recording at normal speed
    let replay = replay_secs(cl) + tail_secs(cl);
    out_duration_main(j, cl) + replay
}

fn out_duration_main(j: &Job, cl: &Clip) -> f64 {
    let base = (cl.end.saturating_sub(cl.start)) as f64 / TICKRATE;
    if !j.slowmo && cl.drops.is_empty() { return base; }
    let kills: Vec<f64> = if j.slowmo { cl.kill_ticks.iter().map(|&k| (k as f64 - cl.start as f64) / TICKRATE).collect() } else { vec![] };
    base + slowmo_segments(&kills, &cl.drops).iter()
        .filter_map(|&(a, b, s)| b.map(|b| (b.min(base) - a.min(base)) * (1.0 / s - 1.0)))
        .sum::<f64>()
}

// Post-processing of one clip: blur, damage numbers, slow-mo, audio merge, custom track and lyrics.
// hud_dir / lyr_dir are folders with HUD and lyrics frames (the job builder prepares the ffconcat), if enabled.
// First video file of an HLAE stream in the take folder (d/<name>/...)
fn stream_file(d: &Path, name: &str) -> Option<PathBuf> {
    fs::read_dir(d.join(name)).ok()?.flatten().map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| ["mp4", "mov", "avi", "mkv"].iter().any(|e| x.eq_ignore_ascii_case(e))))
}

// Fraction of the frame under the mask (lut threshold on luma) over five recorded frames, from 10% to 90%
// of the length. Returns the largest and smallest: one frame may have no sky (camera looking at the floor),
// so checking a single frame isn't enough; that's how the sky vanished in the first recording.
fn mask_coverage(ff: &Path, video: &Path, lut: &str) -> Option<(f64, f64)> {
    let dur = media_duration(ff, video)?;
    let mut res: Vec<f64> = Vec::new();
    for f in [0.1, 0.3, 0.5, 0.7, 0.9] {
        let mut cmd = Command::new(ff);
        cmd.args(["-hide_banner", "-loglevel", "error", "-ss", &format!("{:.2}", dur * f), "-i"]).arg(video)
            .args(["-frames:v", "1", "-vf", &format!("scale=64:36,format=gray,lut=y={lut}"), "-f", "rawvideo", "-"]);
        no_window(&mut cmd);
        let Ok(out) = cmd.output() else { continue };
        if out.stdout.len() < 64 * 36 { continue; }
        res.push(out.stdout.iter().filter(|&&b| b > 127).count() as f64 / out.stdout.len() as f64);
    }
    if res.is_empty() { return None; }
    Some((res.iter().cloned().fold(0.0, f64::max), res.iter().cloned().fold(1.0, f64::min)))
}

// Night look of a clip (Night preset), before all effects, on the raw recording: the weapon in hand glows
// lilac through the HLAE mask. The sky is already starry in the recording (mirv_sky), the map is as in game.
fn night_pre(j: &Job, ff: &Path, d: &Path) -> Option<PathBuf> {
    let src = d.join("video.mp4");
    let out = d.join("video_night.mp4");
    let vm_lut = "if(gte(val\\,10)\\,255\\,0)";
    // the weapon in hand covers at most 45% of the frame (otherwise the stream didn't record a mask)
    let vm = stream_file(d, "cfvm").filter(|vp| mask_coverage(ff, vp, vm_lut).is_some_and(|(mx, _)| mx > 0.002 && mx < 0.45))?;
    let (w, h) = (j.width, j.height);
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(&src).arg("-i").arg(&vm);
    // blend by mask in planar RGB: mask and frame must share a format
    // (in yuv420p the chroma planes are half width and the mask would land on them shifted).
    // Hands with the weapon (viewModelMatte): a light pink-lilac fill by luma (dark details glow too),
    // with a soft glow of the same color on top. HLAE has no separate weapon-without-gloves mask:
    // weaponsMatte is weapons in the world, not in hand.
    let g = format!(
        "[1:v]scale={w}:{h},format=gray,lut=y={vm_lut},gblur=sigma=0.8,split[m1][m2];[m1]format=gbrp[m1g];[0:v]format=gbrp,split[vb][vt];\
         [vt]hue=s=0,format=gbrp,lutrgb=r=val*0.75+95:g=val*0.45+25:b=val*0.7+125,split[t1][t2];\
         [vb][t1][m1g]maskedmerge[vw];[t2]format=rgba[t2a];[t2a][m2]alphamerge,gblur=sigma=16[glow];[vw][glow]overlay=format=rgb,format=yuv420p[out]"
    );
    cmd.arg("-filter_complex").arg(&g).args(["-map", "[out]"]).args(codec_args(None, 14)).arg(&out);
    no_window(&mut cmd);
    (cmd.status().map(|s| s.success()).unwrap_or(false) && out.exists()).then_some(out)
}

// The recording in the new light, before everything else. Its frame rate; None: the clip stays as the game drew it
fn light_pre(j: &Job, ff: &Path, d: &Path, cl: &Clip, i: usize, studio: &mut crate::rec::light::Studio, on: &dyn Fn(f64)) -> Result<Option<u32>, String> {
    if cl.night { return Ok(None); }
    let Some(scene) = j.light_of.get(i).copied().flatten().and_then(|k| j.lights.get(k)) else { return Ok(None) };
    let (clean, depth) = (stream_file(d, crate::mapwords::CLEAN), stream_file(d, crate::mapwords::DEPTH));
    let (Some(clean), Some(depth)) = (clean, depth) else { return Err("no depth in the recording".into()) };
    let least = if j.slowmo || j.edit_fx || !cl.drops.is_empty() || !cl.speed.is_empty() { 3 } else { 1 };
    let w = crate::rec::light::Want {
        ff, size: (j.width, j.height), rec_fps: j.src_fps, fps: j.fps, least, rain: j.rain, bare: !j.words.is_empty(), gpu: j.gpu_encoder.as_deref(),
    };
    studio.take(d, (&clean, &depth), scene, cl.start, &w, on, &|| CANCEL.load(Ordering::SeqCst)).map(Some)
}

// A file of the take in the new light, or as it was recorded
fn lit(d: &Path, name: &str, raw: PathBuf) -> PathBuf {
    Some(d.join(name)).filter(|p| p.exists()).unwrap_or(raw)
}

// Lyrics of the track painted in the map, before all effects. None when there's nothing to paint.
fn words_pre(j: &Job, ff: &Path, d: &Path, cl: &Clip, on: &dyn Fn(f64)) -> Option<PathBuf> {
    if j.words.is_empty() { return None; }
    let (clean, depth) = (stream_file(d, crate::mapwords::CLEAN)?, stream_file(d, crate::mapwords::DEPTH)?);
    let cam = fs::read_dir(d).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "cam"))?;
    let at = |tick: u32| (tick as f64 - cl.start as f64) / TICKRATE;
    let edges = jumps(cl);
    let main_to = edges[0];
    let kills: Vec<f64> = cl.kill_ticks.iter().map(|&k| at(k)).filter(|&k| k >= 0.0).collect();
    let out = d.join("video_words.mp4");
    let (video, clean) = (lit(d, crate::rec::light::LIT, d.join("video.mp4")), lit(d, crate::rec::light::BARE, clean));
    let fps = if j.src_fps > 0 { j.src_fps } else { j.fps * rec_mult(j) } as f64;
    crate::mapwords::compose(&crate::mapwords::Input {
        ff, video: &video, clean: &clean, depth: &depth, cam: &cam, fps, w: j.width as usize, h: j.height as usize,
        segs: &clip_segs(j, cl), edges: &edges, main_to, kills: &kills, fly: cl.fly.as_ref().map(|f| at(f.to)),
        words: &j.words, song: cl.song, gpu: j.gpu_encoder.as_deref(),
    }, &out, on, &|| CANCEL.load(Ordering::SeqCst))?;
    Some(out)
}

fn finish_take(j: &Job, ff: &Path, d: &Path, clip: &Clip, dst: &Path, hud_dir: Option<&Path>, lyr_dir: Option<&Path>, on_progress: &dyn Fn(f64)) -> bool {
    let night = if clip.night { night_pre(j, ff, d) } else { None };
    let words = if clip.night { None } else { words_pre(j, ff, d, clip, &|f| on_progress(f * 0.5)) };
    // the words are half of the work
    let share = if words.is_some() { 0.5 } else { 1.0 };
    let made = words.clone();
    let (v, a) = (night.or(words).unwrap_or_else(|| lit(d, crate::rec::light::LIT, d.join("video.mp4"))), d.join("audio.wav"));
    let has_audio = a.exists();
    let hud = hud_dir.map(|h| h.join("hud.ffconcat")).filter(|p| p.exists());
    let lyr = lyr_dir.map(|h| h.join("lyrics.ffconcat")).filter(|p| p.exists());
    // text multiply layer (letters tint the map itself) and where the camera pulls toward lines
    let lyr_mul = lyr_dir.map(|h| h.join("lyrics_mul.ffconcat")).filter(|p| p.exists() && lyr.is_some());
    let text_zoom: Vec<[f64; 4]> = lyr_dir.and_then(|h| fs::read_to_string(h.join("zoom.json")).ok())
        .and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let music = j.music.as_ref().filter(|m| Path::new(&m.path).exists());
    // ffmpeg input indices: 0 is the video, then whatever there is, in order
    let mut next = 1 + has_audio as usize;
    let mut take = |on: bool| on.then(|| { next += 1; next - 1 });
    let hud_idx = take(hud.is_some());
    let lyr_idx = take(lyr.is_some());
    let mul_idx = take(lyr_mul.is_some());
    let mus_idx = take(music.is_some());

    // The graph goes as a string: -filter_complex_script was removed in ffmpeg 8, and the graph is far from the command line limit
    // recording bigger than the final frame (it was "Mega quality"): downscale first
    let big = media_size(ff, &v).is_some_and(|(w, _)| w > j.width + 16);
    let mut filter = post_filter(j, clip, has_audio, has_rubberband(ff), hud_idx, big);
    let (mut vout, mut aout) = ("[v]", has_audio.then_some("[a]"));
    // Lyrics and track are on the final timeline (after slow-mo): music doesn't slow down
    if let Some(m) = mul_idx {
        // multiply in RGB: white leaves it alone, red tints the picture, dark darkens it
        filter += &format!(";{vout}format=gbrp[vg];[{m}:v]format=gbrp[mg];[vg][mg]blend=all_mode=multiply,format=yuv420p[vm]");
        vout = "[vm]";
    }
    if let Some(i) = lyr_idx {
        filter += &format!(";{vout}[{i}:v]overlay=0:0:format=auto[vl]");
        vout = "[vl]";
    }
        // in pauses the camera eases toward the lyrics line (together with the text)
    if let Some(zf) = text_zoom_filter(&text_zoom, j.width, j.height) {
        filter += &format!(";{vout}{zf}[vtz]");
        vout = "[vtz]";
    }
    if j.kill_flash {
        let segs = clip_segs(j, clip);
        let kills: Vec<f64> = clip.kill_ticks.iter()
            .map(|&k| (k as f64 - clip.start as f64) / TICKRATE)
            .filter(|&t| t >= 0.0)
            .map(|t| out_time(&segs, t)).collect();
        if let Some(ff) = flash_filter(&kills, &j.flash_color, j.height, d) {
            filter += &format!(";{vout}{ff}[vflash]");
            vout = "[vflash]";
        }
    }
    if j.hs_zoom {
        let segs = clip_segs(j, clip);
        let hs: Vec<f64> = clip.hs_ticks.iter()
            .map(|&k| (k as f64 - clip.start as f64) / TICKRATE)
            .filter(|&t| t >= 0.0)
            .map(|t| out_time(&segs, t)).collect();
        if let Some(zf) = hs_zoom_filter(&hs, j.width, j.height) {
            filter += &format!(";{vout}{zf}[vhs]");
            vout = "[vhs]";
        }
    }
    if j.edit_fx {
        let segs = clip_segs(j, clip);
        let on_final = |ticks: &[u32]| -> Vec<f64> {
            ticks.iter().map(|&k| (k as f64 - clip.start as f64) / TICKRATE).filter(|&t| t >= 0.0).map(|t| out_time(&segs, t)).collect()
        };
        // punch-in and RGB split only on the moment's last kill; the bars frame the third-person insert
        // (or the last kill when there's no insert)
        let last = clip.kill_ticks.iter().max().map(|&k| on_final(&[k])).unwrap_or_default();
        let mut bars: Vec<(f64, f64)> = insert_windows(&segs, clip).iter().map(|&(a, b)| (a - 0.15, b + 0.1)).collect();
        if bars.is_empty() { bars = last.iter().map(|&k| (k - 0.45, k + 1.1)).collect(); }
        // the flight at the start has them too, they open when the camera is in the head
        if let Some(f) = &clip.fly { bars.extend(on_final(&[f.to]).iter().map(|&t| (-1.0, t + 0.1))); }
        let p = j.edit_parts;
        let (last, bars) = (if p.hit { last } else { vec![] }, if p.bars { bars } else { vec![] });
        if let Some(ef) = edit_filter(&last, &bars, p.color, j.fps, out_duration(j, clip), j.width, j.height, d) {
            filter += &format!(";{vout}{ef}[vedit]");
            vout = "[vedit]";
        }
    }
    // track beats -> zoom/shake on the final image (after the lyrics, on the final timeline)
    if let Some(m) = music {
        if let Some(mode) = m.beat_fx.as_deref() {
            let start = clip.music_start.unwrap_or(m.offset).max(0.0);
            let beats = crate::rec::music::detect_beats(ff, &m.path, start, out_duration(j, clip));
            if let Some(bf) = beat_filter(&beats, mode, m.beat_amount, j.width, j.height) {
                filter += &format!(";{vout}{bf}[vbeat]");
                vout = "[vbeat]";
            }
        }
    }
    // Pixel world sounds are quiet in the game's mix
    let game_vol = |v: f32| if j.pixel.sounds { v * 10f32.powf(crate::rec::pixel::GAME_GAIN / 20.0) } else { v };
    if mus_idx.is_none() && has_audio && j.pixel.sounds {
        filter += &format!(";[a]aresample=48000,volume={:.2},alimiter=limit={PIXEL_CEIL}:level=disabled[am]", game_vol(1.0));
        aout = Some("[am]");
    }
    if let (Some(i), Some(m)) = (mus_idx, music) {
        let dur = out_duration(j, clip);
        let fade_at = (dur - 1.2).max(0.0);
        let fade_in = if clip.music_fade_in.unwrap_or(true) { ",afade=t=in:d=0.8".to_string() } else { String::new() };
        let fade_out = if clip.music_fade_out.unwrap_or(true) { format!(",afade=t=out:st={fade_at:.2}:d=1.2") } else { String::new() };
        filter += &format!(";[{i}:a]aresample=48000,volume={:.2}{fade_in}{fade_out}[mus]", m.music_vol);
        if has_audio {
        // limiter: track and game audio add up, without it loud parts distort (peaks hit 0 dB)
            filter += &format!(";[a]aresample=48000,volume={:.2}[ga];[ga][mus]amix=inputs=2:duration=first:normalize=0,alimiter=limit={}:level=disabled[am]", game_vol(m.game_vol), if j.pixel.sounds { PIXEL_CEIL } else { 0.9 });
            aout = Some("[am]");
        } else {
            aout = Some("[mus]");
        }
    }

    // "stretched" 4:3: as in game on a stretched resolution, the 4:3 frame is stretched to 16:9 at the same height.
    // Done last so lyrics, HUD and zooms stretch together with the picture, like in game.
    let mut out_w = j.width;
    if j.stretch && j.width * 3 == j.height * 4 {
        let sw = ((j.height as f64 * 16.0 / 9.0 / 2.0).round() * 2.0) as u32;
        filter += &format!(";{vout}scale={sw}:{}:flags=lanczos,setsar=1[vst]", j.height);
        vout = "[vst]";
        out_w = sw;
    }
    // "REC / VICTIM POV" overlay on replays, after stretching so the frame and letters don't get squashed
    if j.replay_mark {
        if let Some(rf) = replay_mark_filter(clip, &clip_segs(j, clip), out_w, j.height) {
            filter += &format!(";{vout}{rf}[vrec]");
            vout = "[vrec]";
        }
    }

    let encode = |enc: Option<&str>| {
        let mut cmd = Command::new(ff);
    // working directory is the take: the flash command file (flash.cmd) is there
        cmd.current_dir(d);
        cmd.arg("-y").arg("-i").arg(&v);
        if has_audio { cmd.arg("-i").arg(&a); }
        if let Some(h) = &hud { cmd.args(["-f", "concat", "-safe", "0", "-i"]).arg(h); }
        if let Some(l) = &lyr { cmd.args(["-f", "concat", "-safe", "0", "-i"]).arg(l); }
        if let Some(l) = &lyr_mul { cmd.args(["-f", "concat", "-safe", "0", "-i"]).arg(l); }
        if let Some(m) = music {
            let mut offset = clip.music_start.unwrap_or(m.offset).max(0.0);
            if m.flow {
                cmd.args(["-stream_loop", "-1"]);
                if let Some(len) = media_duration(ff, Path::new(&m.path)).filter(|l| *l > 1.0) { offset %= len; }
            }
            cmd.args(["-ss", &format!("{offset:.3}"), "-i"]).arg(&m.path);
        }
        cmd.arg("-filter_complex").arg(&filter).args(["-map", vout]);
        if let Some(a) = aout { cmd.args(["-map", a]); }
        cmd.args(codec_args(enc, j.crf));
        if aout.is_some() { cmd.args(["-c:a", "aac", "-b:a", "192k", "-shortest"]); }
        no_window(&mut cmd);
    // ffmpeg reports how much video is encoded (out_time_us), pass the fraction on
        cmd.args(["-progress", "pipe:1", "-nostats"]).arg(dst)
            .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        let Ok(mut child) = cmd.spawn() else { return false };
        let total = out_duration(j, clip).max(0.1);
        if let Some(out) = child.stdout.take() {
            use std::io::BufRead;
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok()) {
                    on_progress(1.0 - share + share * (us / 1e6 / total).clamp(0.0, 1.0));
                }
            }
        }
        child.wait().map(|s| s.success()).unwrap_or(false)
    };
    // If the GPU encoder fails, retry on the CPU: the clip matters more than speed
    let ok = encode(j.gpu_encoder.as_deref()) || (j.gpu_encoder.is_some() && encode(None));
    if let Some(m) = made { let _ = fs::remove_file(m); }
    ok
}

pub fn start_render(app: super::host::Sink, mut job: Job) -> Result<(), String> {
    if job.clips.is_empty() {
        return Err(t!("no clips selected").into());
    }
    if job.clips.iter().any(|clip| !(1..=10).contains(&clip.slot)) {
        return Err(t!("player slot must be between 1 and 10").into());
    }
    // The app asks before closing the game (close_cs2); this is a safety net
    if !job.reuse_last && process_running("cs2.exe") {
        return Err(t!("CS2 is already running, close it and start the render again").into());
    }
    CANCEL.store(false, Ordering::SeqCst);
    flow_music(&mut job);

    let cs2 = PathBuf::from(&job.cs2);
    let cfg_dir = cs2
        .ancestors().nth(3).ok_or(t!("invalid cs2.exe path"))?
        .join("csgo").join("cfg");
    // Recording several times faster than the final video is needed by both blur (subframe blending) and slow-mo
    let rec_fps = job.fps * rec_mult(&job);
    job.src_fps = rec_fps;
    let stamp = if job.stamp.is_empty() { "render".to_string() } else { job.stamp.clone() };
    // A fresh folder for every render so old take folders don't mix with new clips
    let work = PathBuf::from(&job.out).join(".clipforge_tmp").join(&stamp);
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    // Skinned demo copies (~hundreds of MB) from earlier renders: the game held them open while the
    // render ran, so they couldn't be deleted right away
    if let Ok(dirs) = fs::read_dir(work.parent().unwrap_or(&work)) {
        for d in dirs.flatten().map(|e| e.path()).filter(|p| *p != work) {
            remove_copies(&d);
            // sound of a render that didn't get to its end
            for n in 0.. { if fs::remove_file(d.join(format!("track_{n}.wav"))).is_err() { break; } }
            let _ = fs::remove_dir(&d);
        }
    }
    let ff = crate::rec::ffmpeg::find(&job.hlae).unwrap_or_default();
    let placed = place_track(&mut job, &ff, &work)?;
    if placed.quiet {
        let _ = super::host::emit(&app, "render-warning", t!("Nobody sings in this part of the track, so the video comes without lyrics").to_string());
    }
    let reuse = job.reuse_last;
    {
        use super::steps::{Parts, Plan, joins};
        let whole = job.parts_dir.is_none();
        let groups: Vec<Option<u32>> = job.clips.iter().map(|c| c.group).collect();
        let secs = job.clips.iter().map(|c| c.end.saturating_sub(c.start) as f64 / TICKRATE).collect();
        app(Ev::Plan(Plan::new(secs, Parts { reuse, light: !job.lights.is_empty(), join: whole && joins(&groups, job.merge), music: !placed.videos.is_empty(), phone: whole && job.phone })));
    }
    let out_dir = PathBuf::from(&job.out);
    let cache = out_dir.join(LAST_DIR);
    let meta = LastRender {
        clips: job.clips.iter().map(|c| (c.start, c.end)).collect(),
        width: job.width, height: job.height, rec_fps, takes: 0,
        demos: job.clips.iter().map(|c| c.demo.clone().unwrap_or_else(|| job.demo.clone())).collect(),
        moments: {
            let mut groups = std::collections::HashSet::new();
            job.clips.iter().filter(|c| c.group.is_none_or(|g| groups.insert(g))).count()
        },
    };
    if reuse {
        // the last render's raw footage moves to the temp folder, then everything goes as after a recording
        let last = read_last(&out_dir).ok_or(t!("no saved recording from the last render"))?;
        if last.clips != meta.clips || last.takes != meta.clips.len() || last.demos != meta.demos {
            return Err(t!("clips changed since the last render, a new recording is needed").into());
        }
        if (last.width, last.height) != (job.width, job.height) {
            return Err(t!("the resolution differs from the last render, a new recording is needed").into());
        }
        if last.rec_fps < rec_fps {
            return Err(t!("blur and slow-mo need a recording with a higher frame rate, a new recording is needed").into());
        }
        job.src_fps = last.rec_fps;
        for d in takes(&cache) {
            if let Some(name) = d.file_name() { fs::rename(&d, work.join(name)).map_err(|e| e.to_string())?; }
        }
    } else {
        // a new recording replaces the previous cache; take folders go there after merging
        let _ = fs::remove_dir_all(&cache);
        fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
        fs::write(cache.join("meta.json"), serde_json::to_string(&meta).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    // progress marks of earlier renders (cfp_<tick>.cfg) aren't needed anymore
        if let Ok(rd) = fs::read_dir(&cfg_dir) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with(PROGRESS_MARK) { let _ = fs::remove_file(e.path()); }
            }
        }
        let (head, run, files) = build_cfg(&job, rec_fps, &work, &cfg_dir);
        for (name, body) in files {
        // camera path XMLs as they are, the rest is cfg
            let file = if name.ends_with(".xml") { name } else { format!("{name}.cfg") };
            fs::write(cfg_dir.join(file), body).map_err(|e| e.to_string())?;
        }
        fs::write(cfg_dir.join("clipforge.cfg"), head).map_err(|e| e.to_string())?;
        fs::write(cfg_dir.join("clipforge_run.cfg"), run).map_err(|e| e.to_string())?;
    }
    // the game's console.log (-condebug) is where progress marks come from; delete the old one so we don't read stale marks
    let console_log = cfg_dir.parent().map(|p| p.join("console.log")).unwrap_or_default();
    if !reuse { let _ = fs::remove_file(&console_log); }
    // Last line of defense against FACEIT demos with a chicken (CS2 crashes on playdemo): parse.cjs fixes the
    // demo when it's opened, but it may have been parsed earlier, and the skinned copy is written anew. An intact
    // demo isn't changed; the check takes about a second per demo.
    if !reuse {
        let mut demos: Vec<&str> = vec![job.demo.as_str()];
        for c in &job.clips { if let Some(d) = c.demo.as_deref() { if !demos.contains(&d) { demos.push(d); } } }
        for d in demos {
            if let Err(e) = run_node("fixdemo.cjs", &[d]) { log::warn!("fixdemo {d}: {e}"); }
        }
    }

    let hlae_dir = Path::new(&job.hlae).parent().ok_or(t!("invalid HLAE path"))?.to_path_buf();
    // "Mega quality": the window is ULTRA_SS times bigger. A window can't exceed the screen, so for the
    // recording the display switches to a bigger mode (display.rs, needs AMD VSR / NVIDIA DSR)
    let ss = if job.ultra { ULTRA_SS } else { 1 };
    let cmdline = format!(
        "-steam -insecure -novid -console -condebug -windowed -width {} -height {} +playdemo \"{}\" +exec clipforge",
        job.width * ss, job.height * ss, job.demo.replace('\\', "/")
    );
    let total = job.clips.len();
    // HLAE's CS2 hook lives in the x64 subfolder (the root only has the 32-bit CS:GO hook)
    let mut dll = hlae_dir.join("x64").join("AfxHookSource2.dll");
    if !dll.exists() { dll = hlae_dir.join("AfxHookSource2.dll"); }
    if !dll.exists() { return Err(t!("AfxHookSource2.dll not found next to HLAE: {dir}", dir = hlae_dir.display())); }
    // "As in game": the same hook but built with mirv_pov, from the HLAE copy next to it (pov.rs)
    if job.hud == "game" && !reuse { dll = crate::rec::pov::prepare(&hlae_dir)?; }
    // Pixel world goes in before the HLAE hook: it has to be there when the game opens its files
    let pixel_dll = if job.pixel.any() && !reuse { Some(crate::rec::pixel::prepare(&job.cs2, job.pixel)?) } else { None };
    // Max quality: ReShade loads as a second DLL after the HLAE hook, only for this game launch
    let reshade_dll = if job.reshade && !reuse { Some(crate::rec::reshade::prepare()?) } else { None };
    if job.ultra && !reuse {
        if let Err(e) = crate::rec::display::raise_for(job.width * ss, job.height * ss) {
                let _ = super::host::emit(&app, "render-warning", t!("Mega quality without double resolution: {e}. Enable AMD VSR (Adrenalin → gear → Display → Virtual Super Resolution) or NVIDIA DSR", e));
        }
    }

    // from here on we look for a CS2 crash in the Windows event log (crash.rs)
    let render_started = std::time::SystemTime::now();
    app(Ev::Step(StepId::Prep, 0, 1.0));
    app(Ev::Step(StepId::Game, 0, 0.0));
    thread::spawn(move || {
        // not 1 before the step is really over: ffmpeg says so a little too early
        let step = { let app = app.clone(); move |id: StepId, clip: usize, part: f64| app(Ev::Step(id, clip, part.clamp(0.0, 0.999) as f32)) };
        let step_done = { let app = app.clone(); move |id: StepId, clip: usize| app(Ev::Step(id, clip, 1.0)) };
        // a rebuild doesn't need the game: the take folders are already in the temp folder
        let mut child = if reuse { None } else {
            let mut cmd = Command::new(&job.hlae);
            cmd.args(["-customLoader", "-noGui", "-autoStart"]);
            if let Some(px) = &pixel_dll { cmd.arg("-hookDllPath").arg(px); }
            cmd.arg("-hookDllPath").arg(&dll);
            if let Some(rs) = &reshade_dll {
                cmd.arg("-hookDllPath").arg(rs).env("RESHADE_BASE_PATH_OVERRIDE", crate::rec::reshade::own_dir());
            }
        // the recording ffmpeg (HLAE starts it inside the game) logs into the recording folder, which
        // shows why the encoder didn't start (crash.rs)
            if let Some(r) = crate::rec::crash::ffreport(&work) { cmd.env("FFREPORT", r); }
            match cmd.arg("-programPath").arg(&job.cs2).arg("-cmdLine").arg(&cmdline).spawn() {
                Ok(c) => Some(c),
                Err(_) => {
                    restore_settings();
                    let _ = super::host::emit(&app, "render-error", t!("couldn't start HLAE"));
                    return;
                }
            }
        };
        let out = PathBuf::from(&job.out);
        let ff = crate::rec::ffmpeg::find(&job.hlae).unwrap_or_else(|| hlae_dir.join("ffmpeg").join("bin").join("ffmpeg.exe"));
        let prefix = stamp.replace('_', " ");
        // HLAE.exe exits right after starting the game, so we watch cs2.exe itself.
        // A take is ready when the next recording starts, the game closes, or it's the last clip
        // and its files stopped growing. Finished clips are processed right away, without waiting for the game to exit.
        let started = Instant::now();
        let mut seen_game = false;
        let mut handled: HashSet<PathBuf> = HashSet::new();
        let mut sizes: HashMap<PathBuf, (u64, u32)> = HashMap::new();
        let mut made = 0;
        // "Mega quality": what frame width the game actually recorded (the window may not have outgrown the screen)
        let mut ultra_got: Option<u32> = None;
        // the new light: what stays on the graphics card between clips, and why it couldn't be put
        let mut studio = crate::rec::light::Studio::default();
        let mut no_light: Option<String> = None;
        let mut done_clips: Vec<crate::rec::toast::ToastClip> = Vec::new();
        // for each finished clip: (piece group, round, kills), to merge the pieces of one moment
        let mut done_info: Vec<(Option<u32>, u32, usize)> = Vec::new();
        // clips in each finished file: number of the first one and how many
        let mut done_from: Vec<(usize, usize)> = Vec::new();
        // file names given out in this render: in a reel from several demos two moments can share
        // round and kills ("R07 3K"), and the later one used to overwrite the earlier
        let mut names: HashSet<PathBuf> = HashSet::new();
        let mut compare: Vec<CompareItem> = Vec::new();
        let _ = fs::remove_file(cache.join("compare.json"));
        // progress: 70% recording (by tick marks from console.log), 30% assembly (by ffmpeg)
        // the final reel with transitions re-encodes everything and takes minutes: it gets its own share
        // of the bar, otherwise the bar sat at 100% the whole time
        let fin = if job.merge && total >= 2 && job.parts_dir.is_none() { 0.12 } else { 0.0 };
        // and so do the light copies
        let light = if job.phone && job.parts_dir.is_none() { 0.08 } else { 0.0 };
        let emit = |rec: f64, enc: f64| { let _ = super::host::emit(&app, "render-progress", ((0.7 * rec + 0.3 * enc) * (1.0 - fin - light) * 100.0) as f32); };
        let mut rec = 0.0;
        // a recording without video: which take folder and since when (see the check in the loop)
        let mut no_video: Option<(PathBuf, Instant)> = None;
        // at least one processed recording had no video
        let mut had_no_video = false;
        let mut iter = 0u32;
        let mut game = true;
        // The overlay hint runs on its own thread: the main loop is busy merging clips for long stretches,
        // and the hint has to keep up with the demo. It closes its window when stopped.
        let ov_stop = std::sync::Arc::new(AtomicBool::new(false));
        if !reuse {
            let (app, stop, log, clips, work) = (app.clone(), ov_stop.clone(), console_log.clone(), job.clips.clone(), work.clone());
            let key = job.start_key.to_uppercase();
            thread::spawn(move || {
                let total = clips.len();
                let mut done_at: Option<Instant> = None;
                // every take folder that has shown up: finished ones move to the cache right away,
                // so counting the folders present made the clip number jump between 1 and 2
                let mut seen: HashSet<PathBuf> = HashSet::new();
                // sticky: the arm line can scroll out of the log tail while the game sits waiting for the key
                let mut armed = false;
                let mut rec_done = false;
                while !stop.load(Ordering::SeqCst) {
                    let tail = log_tail(&log).unwrap_or_default();
                    let tick = last_progress_tick(&tail);
                    armed |= start_key_armed(&tail);
                    seen.extend(takes(&work));
                    let n = seen.len();
                    let finished = recording_finished(&tail, total);
                    if finished { done_at.get_or_insert_with(Instant::now); }
                    if (finished || n > 0 || tick.is_some()) && !rec_done {
                        let at = n.clamp(1, total.max(1)) - 1;
                        app(Ev::Step(StepId::Game, 0, 1.0));
                        app(if finished { Ev::Step(StepId::Rec, total - 1, 1.0) } else { Ev::Step(StepId::Rec, at, clip_fraction(&clips[at], tick).min(0.999) as f32) });
                        rec_done = finished;
                    }
                        // "recording done" stays up five seconds, after that the game can be minimized and the hint isn't needed
                    if done_at.is_some_and(|t| t.elapsed() > Duration::from_secs(5)) {
                        crate::rec::overlay::hide(&app);
                    } else {
                        let pct = if finished { 100.0 } else { recorded_fraction(&clips, tick, n) * 100.0 };
                        crate::rec::overlay::show(&app, crate::rec::overlay::OverlayState {
                            phase: if finished { "done" } else if n > 0 || tick.is_some() { "rec" } else if armed { "wait" } else { "load" },
                            key: key.clone(),
                            title: String::new(),
                            clip: n.clamp(1, total.max(1)),
                            total,
                            pct: pct as f32,
                        });
                    }
                    thread::sleep(Duration::from_millis(250));
                }
                crate::rec::overlay::close(&app);
            });
        }
        // The game is closed as soon as the last clip is on the disk: joining takes minutes, and the demo that plays on
        // meanwhile takes the processor and the graphics card away from it. `closed` also keeps the end of the render
        // from closing a game the user has started since.
        let (recorded, closed) = (std::sync::Arc::new(AtomicBool::new(false)), std::sync::Arc::new(AtomicBool::new(false)));
        let closer = (!reuse).then(|| {
            let (stop, log, work, total) = (ov_stop.clone(), console_log.clone(), work.clone(), job.clips.len());
            let (recorded, closed) = (recorded.clone(), closed.clone());
            thread::spawn(move || {
                let mut sizes = HashMap::new();
                while !stop.load(Ordering::SeqCst) {
                    if !recorded.load(Ordering::SeqCst) && recording_finished(&log_tail(&log).unwrap_or_default(), total) {
                        recorded.store(true, Ordering::SeqCst);
                    }
                    if recorded.load(Ordering::SeqCst) && takes(&work).last().is_none_or(|d| settled(d, &mut sizes)) {
                        closed.store(true, Ordering::SeqCst);
                        kill_cs2();
                        restore_settings();
                        return;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            })
        });
        let close_game = |closer: Option<thread::JoinHandle<()>>| {
            if let Some(c) = closer { let _ = c.join(); }
            if !reuse && !closed.load(Ordering::SeqCst) { kill_cs2(); restore_settings(); }
        };
        loop {
            if CANCEL.load(Ordering::SeqCst) {
                // the render launched the game, so close it along with the render (no game when rebuilding)
                if let Some(c) = child.as_mut() { let _ = c.kill(); }
                ov_stop.store(true, Ordering::SeqCst);
                close_game(closer);
                let _ = super::host::emit(&app, "render-error", t!("render stopped"));
                return;
            }
            let hlae_alive = child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
            // tasklist is a separate process, so check the game once a second and progress 4 times
            if reuse { game = false; } else if iter % 4 == 0 { game = process_running("cs2.exe"); }
            iter += 1;
            seen_game |= game;
            let running = !reuse && (hlae_alive || game || (!seen_game && started.elapsed() < Duration::from_secs(120)));
            if reuse { rec = 1.0; }

            let dirs = takes(&work);
            // Audio is recorded but no video: the in-game encoder didn't start. No point waiting for the end:
            // every clip would go by and there'd be no video at all (and the game often crashes too)
            if running {
                let stuck = dirs.iter().find(|d| !handled.contains(*d) && video_missing(d)
                    && fs::metadata(d.join("audio.wav")).is_ok_and(|m| m.len() > 512 * 1024));
                match stuck {
                    None => no_video = None,
                    Some(d) if no_video.as_ref().is_none_or(|(p, _)| p != d) => no_video = Some((d.clone(), Instant::now())),
                    Some(_) if no_video.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(10)) => {
                        if let Some(c) = child.as_mut() { let _ = c.kill(); }
                        ov_stop.store(true, Ordering::SeqCst);
                        kill_cs2(); restore_settings();
                        let msg = no_video_msg(&job, crate::rec::crash::encoder_error(&work));
                        crate::rec::crash::remove_fflogs(&work);
                        crate::rec::toast::note(&app, crate::rec::toast::ToastNote {
                            tag: t!("FragLight · CS2 crashed").into(),
                            title: t!("Video wasn't recorded, only audio").into(),
                            sub: t!("Render stopped · details in the app").into(),
                            action: "home".into(),
                        });
                        let _ = super::host::emit(&app, "render-error", msg);
                        return;
                    }
                    Some(_) => {}
                }
            }
            let tail = log_tail(&console_log).unwrap_or_default();
            rec = if recording_finished(&tail, total) { 1.0 }
                // recordings started so far: processed ones plus those still in the temp folder
                else { f64::max(rec, recorded_fraction(&job.clips, last_progress_tick(&tail), handled.len() + dirs.iter().filter(|d| !handled.contains(*d)).count())) };
            for (pos, d) in dirs.iter().enumerate() {
                if handled.contains(d) { continue; }
                    // clip number is how many recordings were processed: finished take folders move to the cache,
                    // so the position in the folder doesn't match the clip number (and used to mix up clips)
                let i = handled.len();
                    // recording ready: the next one started, the game closed, or it's the last clip and the files stopped growing
                let ready = pos + 1 < dirs.len() || !running || (i + 1 >= total && settled(d, &mut sizes));
                if !ready { continue; }
                handled.insert(d.clone());
                had_no_video |= video_missing(d);
                let clip = job.clips.get(i).cloned().unwrap_or_else(|| Clip {
                    account_id: 0, name: String::new(), round: 0, start: 0, end: 0, slot: 1,
                    kill_ticks: vec![], hits: vec![], drops: vec![], music_start: None, cine: None, hs_ticks: vec![], shot_ticks: vec![], inserts: vec![], fly: None, music_fade_in: None, music_fade_out: None, night: false, clean: false, demo: None, group: None, voice: None, tail: None, over: None, speed: vec![], song: 0.0,
                });
                            // "2026-10-30 15-40-12 R05 3K.mp4" sorts by time like the other videos in the folder
                let dst = match &job.parts_dir {
                    Some(pd) => { let _ = fs::create_dir_all(pd); PathBuf::from(pd).join(format!("part_{i:02}.mp4")) }
                    None => out.join(match (clip.round, clip.kill_ticks.len()) {
                            // a piece of a moment: names must differ (two pieces can both be 1K)
                        _ if clip.group.is_some() => format!("{prefix} R{:02} part {:02}.mp4", clip.round, i + 1),
                        (0, _) => format!("{prefix} clip {:02}.mp4", i + 1),
                        (r, 0) => format!("{prefix} R{r:02}.mp4"),
                        (r, k) => format!("{prefix} R{r:02} {k}K.mp4"),
                    }),
                };
                let dst = if job.parts_dir.is_some() { dst } else { unique_name(dst, &mut names) };
                                // Raw footage is deleted only after a successful merge, otherwise it stays so the recording isn't lost
                let hud_dir = work.join(format!("hud_{i}"));
                let hud = (job.hud == "match" || job.keys || job.nick).then_some(hud_dir.as_path());
                let lyr_dir = work.join(format!("lyr_{i}"));
                let done_before = handled.len() - 1;
                let on_progress = |f: f64| emit(rec, (done_before as f64 + f) / total as f64);
                if job.ultra && ultra_got.is_none() {
                    ultra_got = media_size(&ff, &d.join("video.mp4")).map(|(w, _)| w);
                }
                let lights = job.light_of.get(i).copied().flatten().is_some();
                let fps = job.src_fps;
                if lights { step(StepId::Light, i, 0.0); }
                match light_pre(&job, &ff, d, &clip, i, &mut studio, &|f| { step(StepId::Light, i, f); on_progress(f * 0.5) }) {
                    Ok(Some(f)) => job.src_fps = f,
                    Ok(None) => {}
                    Err(_) if CANCEL.load(Ordering::SeqCst) => {}
                    Err(e) => {
                        log::warn!("light: clip {i}: {e}");
                        no_light.get_or_insert(e);
                    }
                }
                step_done(StepId::Light, i);
                step(StepId::Fx, i, 0.0);
                let after = |f: f64| { step(StepId::Fx, i, f); on_progress(if lights { 0.5 + f * 0.5 } else { f }) };
                let done = finish_take(&job, &ff, d, &clip, &dst, hud, Some(lyr_dir.as_path()), &after);
                job.src_fps = fps;
                step_done(StepId::Fx, i);
                for f in [crate::rec::light::LIT, crate::rec::light::BARE] { let _ = fs::remove_file(d.join(f)); }
                if done {
                    made += 1;
                    done_clips.push(crate::rec::toast::ToastClip {
                        path: dst.to_string_lossy().to_string(),
                        name: dst.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                    });
                    done_info.push((clip.group, clip.round, clip.kill_ticks.len()));
                    done_from.push((i, 1));
                                    // a montage piece with the night look: raw footage (with depth and weapon mask streams) stays next to
                                    // the pieces, the next demo clears the cache, and it shows what HLAE recorded
                    if let (Some(pd), true) = (&job.parts_dir, clip.night) {
                        let _ = fs::rename(d, PathBuf::from(pd).join(format!("take_night_{i:02}")));
                    }
                                    // raw footage goes to the "Rebuild without the game" cache (the next render frees the space)
                                    // if there's room; otherwise it's deleted and rebuilding this render will ask for a new recording
                    let room = crate::rec::preflight::free_bytes(&out_dir).is_some_and(|f| f > KEEP_RAW_FREE);
                    let kept = room && d.exists() && d.file_name().is_some_and(|n| fs::rename(d, cache.join(n)).is_ok());
                    if !kept { let _ = fs::remove_dir_all(d); }
                    if let (true, Some(n)) = (kept, d.file_name()) {
                        compare.push(CompareItem {
                            name: dst.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                            out: dst.to_string_lossy().to_string(),
                            take: cache.join(n).join("video.mp4").to_string_lossy().to_string(),
                            dur: out_duration(&job, &clip),
                            segs: clip_segs(&job, &clip),
                        });
                        let _ = fs::write(cache.join("compare.json"), serde_json::to_string(&compare).unwrap_or_default());
                    }
                    let _ = fs::remove_dir_all(&hud_dir);
                    let _ = fs::remove_dir_all(&lyr_dir);
                }
            }

            if handled.len() >= total { rec = 1.0; }
            emit(rec, handled.len().min(total) as f64 / total as f64);
            if handled.len() >= total || (!running && handled.len() >= dirs.len()) { break; }
            thread::sleep(Duration::from_millis(250));
        }
        // All clips recorded and merged: close the game if it's still there, so it doesn't get in the way of the next render
        ov_stop.store(true, Ordering::SeqCst);
        // the game is closed, so video settings changed for ReShade (MSAA) get restored
        close_game(closer);
        if recorded.load(Ordering::SeqCst) { step_done(StepId::Rec, total - 1); }
        // the recording encoder error (if any), before the temp folder gets cleaned up
        let no_video_err = had_no_video.then(|| no_video_msg(&job, crate::rec::crash::encoder_error(&work)));
        crate::rec::crash::remove_fflogs(&work);
        // skinned demo copy (the game is closed, the file isn't locked anymore)
        remove_copies(&work);
        // only removed if empty (remove_dir doesn't touch non-empty folders)
        let _ = fs::remove_dir(&work);
        let _ = fs::remove_dir(out.join(".clipforge_tmp"));
        // The game closed (crashed) before recording finished: console.log has no end of the last clip.
        // Then the last recorded clip is cut off and the following ones weren't recorded at all. Silently
        // calling that "done" is wrong (it happened: a reel of 2 clips instead of 8 without a word).
        let crashed = !reuse && !recorded.load(Ordering::SeqCst) && !recording_finished(&log_tail(&console_log).unwrap_or_default(), total);
        // the cause from the Windows event log: which module crashed, or a GPU driver reset
        let why = if crashed { crate::rec::crash::reason(render_started, Path::new(&job.cs2)) } else { None };
        let at = handled.len().clamp(1, total);
        let crash_msg = crashed.then(|| {
            let mut m = t!("CS2 closed mid-recording on clip {at} of {total}: it's cut off, {left} weren't recorded.", at, total, left = total - at);
            if let Some(w) = &why { m += &t!(" Cause: {why}.", why = w.full.trim_end_matches('.')); }
            m + t!(" Start the render again for the remaining clips")
        });
        // corner notification: the game closed, and you may have been in another window
        let crash_toast = |title: String| {
            crate::rec::toast::note(&app, crate::rec::toast::ToastNote {
                tag: t!("FragLight · CS2 crashed").into(),
                title,
                sub: why.as_ref().map_or_else(|| t!("Windows didn't log a cause: the game may have been closed by hand").into(), |w| t!("{short} · details in the app", short = w.short)),
                action: "home".into(),
            });
        };
        // an edit with missing pieces isn't worth assembling
        if let (Some(msg), true) = (&crash_msg, job.parts_dir.is_some()) {
            let _ = super::host::emit(&app, "render-error", msg.clone());
            crash_toast(t!("CS2 crashed on clip {at} of {total}", at, total));
            return;
        }
        if made == 0 {
            let _ = super::host::emit(&app, "render-error", if handled.is_empty() {
                match &why {
                    // the game crashed before the first recording, so it's not about F10
                    Some(w) => t!("CS2 crashed before recording started. Cause: {why}", why = w.full),
                    None => t!("recording didn't start: press {key} in game once the demo loads", key = job.start_key.to_uppercase()),
                }
            } else if let Some(msg) = &no_video_err {
                msg.clone()
            } else if let Some(msg) = &crash_msg {
                msg.clone()
            } else {
                t!("couldn't assemble the clips, the raw recording is still in {dir}", dir = work.display())
            });
            if crashed && (why.is_some() || !handled.is_empty()) {
                crash_toast(if handled.is_empty() { t!("CS2 crashed before recording started").into() } else { t!("CS2 crashed on clip {at} of {total}", at, total) });
            }
            return;
        }
        // several clips become one reel: "2026-11-01 17-36-17 reel 3 clips.mp4". The separate clips go to
        // the last render cache (where "Before / after" sees them) or stay if that's what was picked.
        // montage pieces get merged by build_montage once every demo is rendered
        if job.parts_dir.is_some() {
            let _ = super::host::emit(&app, "render-progress", 100.0_f32);
            let _ = super::host::emit(&app, "render-done", out.to_string_lossy().to_string());
            return;
        }
        // pieces of one moment (gaps between kills cut) go back into one round clip, no transition
        let runs = group_runs(&done_info);
        step(StepId::Join, 0, 0.0);
        if runs.iter().any(|r| r.len() >= 2) {
            let mut merged = Vec::new();
            let mut from = Vec::new();
            for r in runs {
                let parts: Vec<PathBuf> = done_clips[r.clone()].iter().map(|c| PathBuf::from(&c.path)).collect();
                if parts.len() < 2 { merged.extend(done_clips[r.clone()].iter().cloned()); from.extend(done_from[r].iter().copied()); continue; }
                let (_, round, _) = done_info[r.start];
                let kills: usize = done_info[r.clone()].iter().map(|x| x.2).sum();
                let dst = out.join(if kills > 0 { format!("{prefix} R{round:02} {kills}K.mp4") } else { format!("{prefix} R{round:02}.mp4") });
                let dst = unique_name(dst, &mut names);
                if concat_clips(&ff, &parts, &dst, &cache.join("group.ffconcat")) {
                    for p in &parts { let _ = fs::remove_file(p); }
                        // "Before / after" compares the recording with a single clip, and the pieces are gone now
                    let gone: Vec<String> = parts.iter().map(|p| p.to_string_lossy().to_string()).collect();
                    compare.retain(|c| !gone.contains(&c.out));
                    from.push((done_from[r.start].0, r.len()));
                    merged.push(crate::rec::toast::ToastClip {
                        path: dst.to_string_lossy().to_string(),
                        name: dst.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                    });
                } else {
                        // merge failed: the pieces stay as separate files, nothing is lost
                    merged.extend(done_clips[r.clone()].iter().cloned());
                    from.extend(done_from[r].iter().copied());
                }
            }
            done_clips = merged;
            done_from = from;
            let _ = fs::write(cache.join("compare.json"), serde_json::to_string(&compare).unwrap_or_default());
        }
        // every file that stays gets the track: (file, number of its first clip, how many clips)
        let mut with_track: Vec<(PathBuf, usize, usize)> = Vec::new();
        let files = |clips: &[crate::rec::toast::ToastClip], from: &[(usize, usize)]| -> Vec<(PathBuf, usize, usize)> {
            clips.iter().zip(from).map(|(c, &(i, n))| (PathBuf::from(&c.path), i, n)).collect()
        };
        if job.merge && done_clips.len() >= 2 {
            let parts: Vec<PathBuf> = done_clips.iter().map(|c| PathBuf::from(&c.path)).collect();
            let reel = out.join(format!("{prefix} reel {} clips.mp4", parts.len()));
            // with a transition; if that fails (say, the GPU refused to encode) a plain merge
            let reel_progress = |f: f64| { step(StepId::Join, 0, f); let _ = super::host::emit(&app, "render-progress", (((1.0 - fin - light) + fin * f) * 100.0) as f32); };
            let made_reel = reel_with_transitions(&ff, &parts, &reel, job.gpu_encoder.as_deref(), job.crf, job.edit_fx, job.pixel.sounds, &reel_progress)
                || reel_with_transitions(&ff, &parts, &reel, None, job.crf, job.edit_fx, job.pixel.sounds, &reel_progress)
                || concat_clips(&ff, &parts, &reel, &cache.join("reel.ffconcat"));
            if made_reel {
                if job.keep_parts {
                    with_track = files(&done_clips, &done_from);
                } else {
                    let dir = cache.join("parts");
                    let _ = fs::create_dir_all(&dir);
                    for part in &parts {
                        let Some(name) = part.file_name() else { continue };
                        let moved = dir.join(name);
                        if fs::rename(part, &moved).is_ok() {
                            let from = part.to_string_lossy().to_string();
                            for c in compare.iter_mut().filter(|c| c.out == from) { c.out = moved.to_string_lossy().to_string(); }
                        }
                    }
                    let _ = fs::write(cache.join("compare.json"), serde_json::to_string(&compare).unwrap_or_default());
                }
                done_from = vec![(done_from[0].0, done_from.iter().map(|x| x.1).sum())];
                done_clips = vec![crate::rec::toast::ToastClip {
                    path: reel.to_string_lossy().to_string(),
                    name: reel.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                }];
            }
        }
        with_track.extend(files(&done_clips, &done_from));
        step_done(StepId::Join, 0);
        let mut silent = false;
        for (k, (file, i, n)) in with_track.iter().enumerate() {
            step(StepId::Music, 0, k as f64 / with_track.len() as f64);
            let Some(&(v, at)) = placed.clips.get(*i) else { continue };
            let (wav, all) = &placed.videos[v];
            silent |= !add_track(&ff, file, wav, at, *n == *all);
        }
        for (wav, _) in &placed.videos { let _ = fs::remove_file(wav); }
        step_done(StepId::Music, 0);
        // the videos are complete by now: a copy that fails or is stopped takes nothing away
        let mut no_copy = false;
        if light > 0.0 {
            let videos: Vec<PathBuf> = done_clips.iter().map(|c| PathBuf::from(&c.path)).collect();
            for (k, v) in videos.iter().enumerate() {
                let progress = |f: f64| { step(StepId::Phone, 0, (k as f64 + f) / videos.len() as f64); let _ = super::host::emit(&app, "render-progress", ((1.0 - light + light * (k as f64 + f) / videos.len() as f64) * 100.0) as f32); };
                let stop = || CANCEL.load(Ordering::SeqCst);
                match phone_copy(&ff, v, job.fps, &stop, &progress) {
                    Some(p) => done_clips.push(crate::rec::toast::ToastClip {
                        name: p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                        path: p.to_string_lossy().to_string(),
                    }),
                    None if stop() => break,
                    None => no_copy = true,
                }
            }
            step_done(StepId::Phone, 0);
        }
        let _ = fs::remove_dir(&work);
        let _ = fs::remove_dir(out.join(".clipforge_tmp"));
        let _ = super::host::emit(&app, "render-progress", 100.0_f32);
        let _ = super::host::emit(&app, "render-done", out.to_string_lossy().to_string());
        if no_light.is_some() { let _ = super::host::emit(&app, "render-warning", t!("The video is ready, but the new light couldn't be put on all clips: the graphics card didn't manage it. Close other heavy programs or pick a smaller resolution").to_string()); }
        if silent { let _ = super::host::emit(&app, "render-warning", t!("The video is ready, but the track couldn't be put into it").to_string()); }
        if no_copy { let _ = super::host::emit(&app, "render-warning", t!("The video is ready, but the light copy for the phone couldn't be made").to_string()); }
        // after render-done: it doesn't clear the error by itself, so the warning stays visible
        if let Some(msg) = &crash_msg { let _ = super::host::emit(&app, "render-warning", msg.clone()); }
        // the game window didn't outgrow the screen: clips are built, but without the resolution headroom
        if let Some(w) = ultra_got.filter(|&w| w + 16 < job.width * ULTRA_SS) {
            let _ = super::host::emit(&app, "render-warning", t!(
                "Mega quality: the game recorded a frame {w} wide instead of {need}, the window didn't outgrow the screen. Clips are ready but without double resolution. Enable AMD VSR (Adrenalin → gear → Display → Virtual Super Resolution) or NVIDIA DSR",
                w, need = job.width * ULTRA_SS
            ));
        }
        // corner notification: you may have minimized the game and left, the clips are ready. After a crash it says
        // what happened instead of "done" (clips recorded before the crash are still in the folder)
        if crashed {
            crash_toast(t!("CS2 crashed on clip {at} of {total} · clips done: {made}", at, total, made));
        } else {
            crate::rec::toast::show(&app, crate::rec::toast::ToastData { clips: done_clips, hlae: job.hlae.clone(), out: job.out.clone(), note: None });
        }
    });
    Ok(())
}


#[cfg(test)]
mod phone_tests {
    use super::*;

    #[test]
    fn sizes_for_phones() {
        let of = |w, h| phone_size(w, h);
        assert_eq!([of(1706, 960), of(1920, 1080), of(3840, 2160), of(1080, 1920), of(1080, 1080)], [(1920, 1080), (1920, 1080), (1920, 1080), (1080, 1920), (1080, 1080)]);
        assert_eq!([of(1280, 720), of(720, 1280), of(960, 720), of(1280, 960)], [(1280, 720), (720, 1280), (960, 720), (1440, 1080)]);
    }

    /// The whole way of a render without the game: two recordings made here become a reel with its copy
    #[test]
    fn a_render_ends_with_the_light_copy() {
        use crate::rec::host::Ev;
        let Some(ff) = crate::ffmpeg::find("") else { return };
        let dir = std::env::temp_dir().join(format!("fraglight_reel_{}", std::process::id()));
        let last = dir.join(LAST_DIR);
        for i in 0..2 {
            let take = last.join(format!("take{i:04}"));
            fs::create_dir_all(&take).unwrap();
            let ok = Command::new(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x960:r=120:d=2", "-f", "lavfi", "-i", "sine=d=2:r=48000",
                "-map", "0:v", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]).arg(take.join("video.mp4")).args(["-map", "1:a"]).arg(take.join("audio.wav")).status().unwrap();
            assert!(ok.success());
        }
        // only looked for, a render without the game never loads it
        fs::write(dir.join("AfxHookSource2.dll"), "").unwrap();
        let demo = "x.dem".to_string();
        let meta = LastRender { clips: vec![(1000, 1128), (3000, 3128)], width: 1280, height: 960, rec_fps: 120, takes: 2, demos: vec![demo.clone(), demo.clone()], moments: 2 };
        fs::write(last.join("meta.json"), serde_json::to_string(&meta).unwrap()).unwrap();
        let clip = |s: u32| serde_json::json!({ "accountId": 1, "name": "a", "round": 3, "start": s, "end": s + 128, "slot": 2 });
        let job: Job = serde_json::from_value(serde_json::json!({
            "demo": demo, "hlae": dir.join("HLAE.exe"), "cs2": "C:/g/game/bin/win64/cs2.exe", "out": dir, "fps": 120, "blur": false, "fov": 90,
            "width": 1280, "height": 960, "crf": 18, "vmFov": 68.0, "vmX": 2.5, "vmY": 0.0, "vmZ": -1.5, "stretch": true, "stamp": "2026-12-31_09-16-14",
            "voiceIndices": 0, "voiceIndicesHigh": 0, "reuseLast": true, "merge": true, "phone": true, "clips": [clip(1000), clip(3000)],
        })).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let sink: crate::rec::host::Sink = std::sync::Arc::new(move |e| drop(tx.send(e)));
        start_render(sink, job).unwrap();
        let (mut at, mut toast) = (0.0f32, None);
        let mut steps = None;
        while toast.is_none() {
            match rx.recv_timeout(Duration::from_secs(60)).expect("the render went silent") {
                Ev::Progress(p) => { assert!(p >= at - 0.01, "back from {at} to {p}"); at = p; }
                Ev::Plan(p) => steps = Some(crate::rec::steps::Steps::new(p, Instant::now())),
                Ev::Step(id, clip, part) => steps.as_mut().unwrap().step(id, clip, part, Instant::now()),
                Ev::Toast(t) => toast = Some(t),
                Ev::Error(e) | Ev::Warning(e) => panic!("{e}"),
                _ => {}
            }
        }
        let made: Vec<String> = toast.unwrap().clips.iter().map(|c| c.name.clone()).collect();
        assert_eq!(made, ["2026-12-31 09-16-14 reel 2 clips.mp4", "2026-12-31 09-16-14 reel 2 clips (phone).mp4"]);
        assert_eq!(at, 100.0);
        let steps = steps.unwrap();
        assert_eq!(steps.rows.iter().map(|r| r.id).collect::<Vec<_>>(), [StepId::Prep, StepId::Fx, StepId::Join, StepId::Phone]);
        assert!(steps.rows.iter().all(|r| r.state == crate::rec::steps::State::Done), "{steps:?}");
        let len = |n: &String| media_duration(&ff, &dir.join(n)).unwrap();
        assert!((len(&made[0]) - len(&made[1])).abs() < 0.05);
        assert_eq!(media_size(&ff, &dir.join(&made[1])).unwrap().1, 1080);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_light_copy_is_made_next_to_the_video() {
        let Some(ff) = crate::ffmpeg::find("") else { return };
        let dir = std::env::temp_dir().join(format!("fraglight_phone_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let video = dir.join("2026-12-31 09-16-14 reel 2 clips.mp4");
        let made = Command::new(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1706x960:r=120:d=2", "-f", "lavfi", "-i", "sine=d=2",
            "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac"]).arg(&video).status().unwrap();
        assert!(made.success());
        let seen = std::cell::Cell::new(0.0);
        let copy = phone_copy(&ff, &video, 120, &|| false, &|f| seen.set(f)).unwrap();
        assert_eq!(copy.file_name().unwrap(), "2026-12-31 09-16-14 reel 2 clips (phone).mp4");
        assert_eq!(media_size(&ff, &copy), Some((1920, 1080)));
        assert!((media_duration(&ff, &copy).unwrap() - media_duration(&ff, &video).unwrap()).abs() < 0.05);
        let info = Command::new(&ff).arg("-i").arg(&copy).output().unwrap();
        let info = String::from_utf8_lossy(&info.stderr).to_string();
        assert!(info.contains("60 fps") && info.contains("Audio: aac"), "{info}");
        assert!(seen.get() > 0.9);
        // stopped: no half of a file is left, the video stays
        fs::remove_file(&copy).unwrap();
        assert!(phone_copy(&ff, &video, 120, &|| true, &|_| {}).is_none());
        assert!(!copy.exists() && video.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod replay_voice_tests {
    use super::*;

    fn job(replay_voice: bool) -> Job {
        let clip = |s: u32, e: u32| serde_json::json!({ "accountId": 1, "name": "a", "round": 3, "start": s, "end": e, "slot": 2,
            "cine": { "kill": e - 64, "victims": [{ "kill": e - 64, "slot": 7 }] } });
        serde_json::from_value(serde_json::json!({
            "demo": "x.dem", "hlae": "h", "cs2": "c", "out": "o", "fps": 60, "blur": false, "fov": 90,
            "width": 1280, "height": 960, "crf": 18, "vmFov": 68.0, "vmX": 2.5, "vmY": 0.0, "vmZ": -1.5,
            "voiceIndices": 1023, "voiceIndicesHigh": 0, "replayVoice": replay_voice,
            "clips": [clip(1000, 2000), clip(3000, 4000)],
        })).unwrap()
    }

    fn file<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
        &files.iter().find(|(n, _)| n == name).unwrap().1
    }

    #[test]
    fn start_key_works_only_once_and_only_after_load() {
        let mut j = job(false);
        j.start_key = "f10".into();
        let (head, run, files) = build_cfg(&j, 60, Path::new("w"), Path::new("cfg"));
        // at launch the key only prints a hint, and is armed at a demo tick
        assert!(head.contains("bind f10 \"exec clipforge_loading\"\n"));
        assert!(!head.contains("exec clipforge_run"));
        assert!(head.contains("mirv_cmd addAtTick 96 \"exec clipforge_arm\"\n"));
        assert_eq!(file(&files, "clipforge_arm"), "bind f10 \"exec clipforge_run\"\n");
        // the first press takes the key away before scheduling anything
        assert!(run.starts_with("bind f10 \"exec clipforge_busy\"\nmirv_cmd clear\n"));
        assert!(!file(&files, "clipforge_busy").contains("exec"));
        assert!(start_key_armed("execing clipforge_arm.cfg"));
        assert!(!start_key_armed("execing clipforge_loading.cfg"));
    }

    #[test]
    fn one_track_flows_through_the_reel() {
        let mut j = job(false);
        j.clips.iter_mut().for_each(|c| c.cine = None);
        j.music = serde_json::from_value(serde_json::json!({ "path": "m", "offset": 0.0, "musicVol": 0.1, "gameVol": 1.0, "flow": true })).unwrap();
        let got = |j: &Job| j.clips.iter().map(|c| (c.music_start.unwrap(), c.music_fade_in.unwrap(), c.music_fade_out.unwrap())).collect::<Vec<_>>();
        let len = out_duration(&j, &j.clips[0]);
        flow_music(&mut j);
        assert_eq!(got(&j), vec![(0.0, true, false), (len - REEL_XFADE, false, true)]);
        // separate files: each one gets the track from the start
        j.merge = false;
        flow_music(&mut j);
        assert_eq!(got(&j), vec![(0.0, true, true), (0.0, true, true)]);
        // pieces of one moment are joined without a transition
        j.clips.iter_mut().for_each(|c| c.group = Some(1));
        flow_music(&mut j);
        assert_eq!(got(&j), vec![(0.0, true, false), (len, false, true)]);
    }

    #[test]
    fn videos_know_where_kills_are() {
        let mut j = job(false);
        for c in &mut j.clips {
            c.cine = None;
            c.kill_ticks = vec![c.start + 320, c.start + 640];
            c.shot_ticks = vec![c.start + 310, c.start + 640, c.end + 5];
        }
        let third = j.clips[1].start + 700;
        j.clips[1].kill_ticks.push(third);
        let one = videos(&j);
        assert_eq!(one.len(), 1);
        let (t, len) = (&one[0].timeline, 1000.0 / 64.0);
        assert!((t.secs - (2.0 * len - REEL_XFADE)).abs() < 1e-9);
        assert_eq!((t.kills[0].at, t.kills[2].at), (5.0, len - REEL_XFADE + 5.0));
        assert_eq!((one[0].shots.len(), t.cuts.clone(), t.slow.len()), (4, vec![len - REEL_XFADE], 0));
        // the last kill of the bigger moment weighs the most
        let top = t.kills.iter().max_by(|a, b| a.weight.total_cmp(&b.weight)).unwrap();
        assert_eq!(top.at, t.kills[4].at);
        // slow motion moves the second kill away, separate files start from zero
        j.slowmo = true;
        j.merge = false;
        let two = videos(&j);
        assert_eq!(two.len(), 2);
        assert!(two[1].timeline.kills[1].at > 10.5 && !two[1].timeline.slow.is_empty());
        assert!((two[0].timeline.secs - out_duration(&j, &j.clips[0])).abs() < 1e-9);
    }

    #[test]
    fn plates_of_the_talking_are_a_part_of_the_game_hud() {
        let parts = |hud: &str, on: bool| {
            let mut j = job(false);
            (j.hud, j.voice_hud) = (hud.into(), on);
            let (_, run, _) = build_cfg(&j, 60, Path::new("w"), Path::new("cfg"));
            run.lines().find_map(|l| l.strip_prefix("mirv_pov_parts ")).map(|n| n.parse::<u32>().unwrap())
        };
        assert_eq!(parts("game", true), Some(16383));
        assert_eq!(parts("game", false), Some(16367));
        assert_eq!(parts("full", true), None);
    }

    #[test]
    fn replay_mutes_voice_and_clip_end_restores_it() {
        let (head, _, files) = build_cfg(&job(false), 60, Path::new("w"), Path::new("cfg"));
        assert!(head.contains("tv_listen_voice_indices 1023\n"));
        assert!(file(&files, "cf_0_rep0").starts_with("tv_listen_voice_indices 0\ntv_listen_voice_indices_h 0\n"));
        let end = file(&files, "cf_0_e");
        assert!(end.contains("tv_listen_voice_indices_h 0\ntv_listen_voice_indices 1023\n"));
        // voice comes back before the next clip starts
        assert!(end.find("tv_listen_voice_indices 1023").unwrap() < end.find("demo_gototick").unwrap());
    }

    #[test]
    fn overlapping_clips_stay_out_of_each_other() {
        // two players of one round: the second moment starts and ends inside the first one
        let mut j = job(false);
        j.clips.push(j.clips[1].clone());
        j.clips.iter_mut().for_each(|c| c.cine = None);
        (j.clips[1].start, j.clips[1].end, j.clips[1].slot) = (1200, 1900, 5);
        let (_, run, files) = build_cfg(&j, 60, Path::new("w"), Path::new("cfg"));
        assert!(run.contains("addAtTick 1000 \"exec cf_0_s\"") && !run.contains("cf_1_") && !run.contains("cf_2_"));
        assert!(file(&files, "cf_0_e").ends_with("mirv_cmd clear\nexec cf_0_next\ndemo_gototick 1136\n"));
        let next = file(&files, "cf_0_next");
        assert!(next.contains("addAtTick 1200 \"exec cf_1_s\"") && next.contains("addAtTick 1900 \"exec cf_1_e\""));
        assert!(!next.contains("cf_0_") && !next.contains("cf_2_"));
        assert!(file(&files, "cf_1_next").contains("cf_2_s"));
        // another demo: only its first clip is set up with it
        j.clips[1].demo = Some("y.dem".into());
        j.clips[2].demo = Some("y.dem".into());
        let (_, _, files) = build_cfg(&j, 60, Path::new("w"), Path::new("cfg"));
        let load = file(&files, "cf_1_load");
        assert!(load.contains("cf_1_s") && !load.contains("cf_2_") && files.iter().all(|f| f.0 != "cf_0_next"));
    }

    #[test]
    fn edit_pack_parts_turn_off_on_their_own() {
        let dir = std::env::temp_dir().join(format!("fraglight_edit_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let make = |kills: &[f64], bars: &[(f64, f64)], color| {
            let f = edit_filter(kills, bars, color, 30, 2.0, 1280, 720, &dir).unwrap();
            (f, fs::read_to_string(dir.join("edit.cmd")).unwrap())
        };
        let (f, cmd) = make(&[1.0], &[(0.5, 1.5)], true);
        assert!(f.starts_with("colorbalance") && f.contains("rgbashift") && cmd.contains("scale@ed w 14") && cmd.contains("drawbox@bt y 0"), "{f}");
        // nothing on: one line that leaves the picture as it is
        let (f, cmd) = make(&[], &[], false);
        assert!(f.starts_with("sendcmd") && !f.contains("rgbashift"), "{f}");
        assert!(cmd.lines().count() == 1 && cmd.contains("scale@ed w 1280") && cmd.contains("drawbox@bt y -72"), "{cmd}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn insert_is_spliced_after_the_kill() {
        let mut j = job(false);
        j.slowmo = true;
        j.edit_fx = true;
        let mut c = j.clips[0].clone();
        // kill at 1936 (14.625 s), window 1914..1987; one replay of 125 ticks before it in the recording
        c.inserts = vec![Insert { kill: 1936, from: 1914, to: 1987, xml: String::new() }];
        j.clips[0] = c.clone();
        let segs = clip_segs(&j, &c);
        let base = 1000.0 / 64.0 + 125.0 / 64.0;
        let ins = segs.iter().position(|s| s.2 == INSERT_SPEED).unwrap();
        // the insert comes from the end of the recording, after its 1 s lead, and only once
        assert!((segs[ins].0 - (base + 1.0)).abs() < 1e-9 && (segs[ins].1.unwrap() - (base + 1.0 + 73.0 / 64.0)).abs() < 1e-9);
        assert_eq!(segs.iter().filter(|s| s.2 == INSERT_SPEED).count(), 1);
        // before it the clip runs up to just past the kill, after it the clip goes on from the window end
        assert!((segs[ins - 1].1.unwrap() - (936.0 / 64.0 + 0.06)).abs() < 1e-9);
        assert!((segs[ins + 1].0 - 987.0 / 64.0).abs() < 1e-9);
        // no gaps or overlaps in what's left of the clip, the replay still follows the clip
        let main: Vec<_> = segs.iter().filter(|s| s.2 != INSERT_SPEED).collect();
        for w in main.windows(2) {
            let jump = w[1].0 - w[0].1.unwrap();
            assert!(jump.abs() < 1e-9 || (w[0].1.unwrap() - (936.0 / 64.0 + 0.06)).abs() < 1e-9, "{segs:?}");
        }
        assert!((main.last().unwrap().1.unwrap() - base).abs() < 1e-9);
        // a second before the kill maps before the insert, the replay start after it
        let win = insert_windows(&segs, &c);
        assert_eq!(win.len(), 1);
        assert!(out_time(&segs, 936.0 / 64.0 - 1.0) < win[0].0);
        assert!(out_time(&segs, 1000.0 / 64.0) > win[0].1);
        assert!((out_duration(&j, &c) - segs.iter().map(|s| (s.1.unwrap() - s.0) / s.2).sum::<f64>()).abs() < 1e-9);
        // the game seeks a second early and the window end hands over to the clip end
        let (_, _, files) = build_cfg(&j, 180, Path::new("w"), Path::new("cfg"));
        assert!(file(&files, "cf_0_ins0").contains("addAtTick 1987 \"exec cf_0_ins0_x\"\ndemo_gototick 1850\n"));
        assert!(file(&files, "cf_0_ins0_x").ends_with("exec cf_0_e\n"));
        assert!(file(&files, "cf_0_rep0").contains("exec cf_0_ins0"));
    }

    #[test]
    fn replay_mark_covers_only_the_replays() {
        let j = job(false);
        assert!(j.replay_mark);
        // clip 1000..2000 is 15.625 s, the replay 2000-64-77 .. 2000-64+48 is 125 ticks
        let f = replay_mark_filter(&j.clips[0], &clip_segs(&j, &j.clips[0]), 1280, 960).unwrap();
        assert!(f.contains("between(t,15.625,17.578)"));
        assert!(f.contains("VICTIM POV"));
        let mut c = j.clips[0].clone();
        c.cine = None;
        assert!(replay_mark_filter(&c, &clip_segs(&j, &c), 1280, 960).is_none());
    }

    #[test]
    fn clip_voice_overrides_job_voice() {
        let mut j = job(false);
        j.clips[1].voice = Some((12, 0));
        let (_, _, files) = build_cfg(&j, 60, Path::new("w"), Path::new("cfg"));
        assert!(!file(&files, "cf_0_s").contains("tv_listen_voice"));
        assert!(file(&files, "cf_1_s").contains("tv_listen_voice_indices_h 0\ntv_listen_voice_indices 12\n"));
        assert!(file(&files, "cf_1_e").contains("tv_listen_voice_indices 12\n"));
    }

    #[test]
    fn tail_goes_after_replays_to_the_spawn() {
        let mut j = job(false);
        j.clips[0].tail = Some(Tail { from: 2500, to: 2756, xml: Some("<campath/>".into()) });
        let (_, _, files) = build_cfg(&j, 60, Path::new("w"), Path::new("cfg"));
        // the last replay leads into the reaction, not the clip end
        assert!(file(&files, "cf_0_rep0").contains("\"exec cf_0_tail\""));
        let t = file(&files, "cf_0_tail");
        // voices come back, the demo goes to spawn, the fly-around turns on and off at the end
        assert!(t.starts_with("tv_listen_voice_indices_h 0\ntv_listen_voice_indices 1023\nmirv_cmd clear\n"));
        assert!(t.contains("mirv_cmd addAtTick 2502 \"exec cf_0_tail_on\"\n"));
        assert!(t.contains("mirv_cmd addAtTick 2756 \"exec cf_0_tail_off\"\n"));
        assert!(t.ends_with("spec_player 2\ndemo_gototick 2500\n"));
        assert!(file(&files, "cf_0_tail_off").ends_with("exec cf_0_e\n"));
        // the second clip gets its schedule
        assert!(file(&files, "cf_0_e").contains("mirv_cmd clear\nexec cf_0_next\n"));
        assert!((tail_secs(&j.clips[0]) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn tail_without_replays_starts_at_clip_end() {
        let mut j = job(false);
        j.clips[0].cine = None;
        j.clips[0].tail = Some(Tail { from: 2500, to: 2756, xml: None });
        let (_, c, files) = build_cfg(&j, 60, Path::new("w"), Path::new("cfg"));
        assert!(c.contains("mirv_cmd addAtTick 2000 \"exec cf_0_tail\"\n"));
        assert!(!file(&files, "cf_0_tail").contains("tail_on"));
        assert!(file(&files, "cf_0_e").contains("mirv_cmd clear\nexec cf_0_next\n"));
    }

    #[test]
    fn ultra_downscales_first_and_cleans() {
        let mut j = job(false);
        let g = post_filter(&j, &j.clips[0], true, false, None, false);
        assert!(!g.contains("lanczos"));
        j.ultra = true;
        j.blur = true;
        let g = post_filter(&j, &j.clips[0], true, false, None, false);
        // downscale to the final size first, then blur on the smaller frame
        assert!(g.starts_with("[0:v]scale=1280:960:flags=lanczos,hqdn3d"));
        assert!(g.contains("[vu]tmix=frames=3[vb]"));
    }

    #[test]
    fn a_long_trail_stops_at_the_jumps_of_the_recording() {
        let mut j = job(false);
        (j.blur, j.blur_len, j.blur_samples) = (true, Some(2.5), 12);
        // 12 recorded frames in a 60th of a second: 30 in the trail. The clip is 1000 ticks long, a replay follows
        let g = post_filter(&j, &j.clips[0], true, false, None, false);
        assert_eq!((g.matches("tmix=frames=30:").count(), g.matches("concat=n=2[vb]").count()), (2, 1), "{g}");
        assert!(g.contains("[bs0]trim=start_frame=24:end_frame=11250,") && g.contains("[bs1]trim=start_frame=11274,"), "{g}");
        j.blur_short = true;
        assert!(post_filter(&j, &j.clips[0], true, false, None, false).contains("tmix=frames=15:"));
        j.clips[0].cine = None;
        let g = post_filter(&j, &j.clips[0], true, false, None, false);
        assert!(!g.contains("concat") && g.contains("tpad=start=24:start_mode=clone:stop=7:"), "{g}");
        // as strong at any frame rate of the video
        (j.blur_short, j.fps, j.blur_samples) = (false, 120, 6);
        assert!(post_filter(&j, &j.clips[0], true, false, None, false).contains("tmix=frames=30:"));
        j.blur = false;
        assert!(!post_filter(&j, &j.clips[0], true, false, None, false).contains("tmix"));
    }

    // a wrong picture at the start, a flash in frame 60 of black pictures, then white from frame 120 on: where the light goes
    #[test]
    fn the_trail_is_around_its_moment() {
        let ff = crate::ffmpeg::find("").unwrap_or_else(|| "ffmpeg".into());
        if Command::new(&ff).arg("-version").output().is_err() { return; }
        let run = |jumps: &[f64]| -> Vec<u8> {
            let g = long_blur("0:v", 2.5, 360, jumps).unwrap();
            let src = "color=black:s=16x16:r=360:d=0.5,format=gray,geq=lum='if(lt(N,6)+eq(N,60)+gte(N,120),255,0)'";
            let mut cmd = Command::new(&ff);
            cmd.args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", src, "-filter_complex", &format!("{g}[vb]fps=360[v]"), "-map", "[v]", "-pix_fmt", "gray", "-f", "rawvideo", "-"]);
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            out.stdout.chunks_exact(256).map(|f| f[100]).collect()
        };
        let v = run(&[]);
        assert_eq!(v.len(), 180);
        let lit: Vec<usize> = (0..100).filter(|&i| v[i] > 0).collect();
        assert_eq!((lit[0], lit[lit.len() - 1]), (53, 67), "{v:?}");
        // white comes softly around frame 120, and at once where the recording jumps there
        assert!(v[115] > 20 && (100..155).contains(&v[120]) && v[126] < 255, "{v:?}");
        // the game is late with the new camera by up to 12 frames
        for late in [0.0, 5.0, 11.0] {
            let v = run(&[(120.0 - late) / 360.0]);
            assert_eq!((v.len(), v[119], v[134], v[179]), (180, 0, 255, 255), "{v:?}");
            assert!(v[90..].iter().all(|x| [0, 255].contains(x)), "{v:?}");
        }
    }

    #[test]
    fn blur_samples_set_window_and_record_rate() {
        let mut j = job(false);
        j.blur = true;
        assert_eq!(rec_mult(&j), 3);
        j.blur_samples = 12;
        assert_eq!(rec_mult(&j), 12);
        let g = post_filter(&j, &j.clips[0], true, false, None, false);
        assert!(g.contains("[0:v]tmix=frames=12:weights='0.57 0.69 0.80 0.90 0.96 1.00 1.00 0.96 0.90 0.80 0.69 0.57'[vb]"));
        // 180°: half the window
        j.blur_short = true;
        assert!(post_filter(&j, &j.clips[0], true, false, None, false).contains("tmix=frames=6:"));
        // high fps means fewer subframes, but never less than three
        j.fps = 240;
        assert_eq!(rec_mult(&j), 4);
        j.fps = 480;
        assert_eq!(rec_mult(&j), 3);
        // rebuilding from a faster recording: window by the real raw footage
        j.fps = 60;
        j.blur_samples = 3;
        j.blur_short = false;
        j.src_fps = 600;
        assert!(post_filter(&j, &j.clips[0], true, false, None, false).contains("tmix=frames=10:"));
        j.blur = false;
        assert!(!post_filter(&j, &j.clips[0], true, false, None, false).contains("tmix"));
    }

    #[test]
    fn replay_past_the_match_end_goes_without_trueview() {
        let mut j = job(false);
        let (_, _, files) = build_cfg(&j, 60, Path::new("w"), Path::new("cfg"));
        assert!(files.iter().all(|f| !f.1.contains("cl_demo_predict")));
        let last = replays(&j.clips[0]).len() - 1;
        j.clips[0].over = Some(replays(&j.clips[0])[last].1 - REPLAY_TAIL);
        let (_, _, files) = build_cfg(&j, 60, Path::new("w"), Path::new("cfg"));
        assert!(file(&files, &format!("cf_0_rep{last}")).contains("cl_demo_predict 0\n"));
        assert!(file(&files, "cf_0_e").contains("cl_demo_predict 1\n"));
    }

    #[test]
    fn track_speeds_put_every_kill_where_the_fit_wants_it() {
        use crate::music::fit::map;
        // merged into a reel, separate files, pieces of one moment, with slow-mo and an insert
        for (merge, group, slowmo, insert) in [(true, false, false, false), (false, false, false, false), (true, true, false, false), (true, false, true, false), (true, false, false, true)] {
            let mut j = job(false);
            j.merge = merge;
            j.slowmo = slowmo;
            for c in &mut j.clips {
                c.kill_ticks = vec![c.start + 200, c.start + 520, c.end - 64];
                if group { c.group = Some(1); }
                if insert { c.inserts = vec![Insert { kill: c.end - 64, from: c.end - 86, to: c.end - 13, xml: String::new() }]; }
            }
            let before = videos(&j);
            let mut i = 0;
            let mut want: Vec<Vec<f64>> = Vec::new();
            for v in &before {
                let cuts = [0.0, 0.2, 2.1, 3.0, 7.5, 9.0, 16.4, 20.0, v.timeline.secs + 5.0];
                let speed: Vec<(f64, f64, f64)> = cuts.windows(2).enumerate().map(|(k, w)| (w[0], w[1], [1.0, 1.08, 0.93, 1.0, 1.05, 0.96, 1.1, 0.95][k])).collect();
                want.push(v.timeline.kills.iter().map(|k| map(&speed, k.at)).collect());
                let starts: Vec<f64> = std::iter::once(0.0).chain(v.timeline.cuts.iter().copied()).collect();
                let mut at = 0.0;
                for (k, &from) in starts.iter().enumerate() {
                    let len = out_duration(&j, &j.clips[i]);
                    let segs = clip_segs(&j, &j.clips[i]);
                    let (s, end) = clip_speed(&speed, (from, len), at, &v.timeline.kills, &insert_windows(&segs, &j.clips[i]));
                    j.clips[i].speed = s;
                    at = end - starts.get(k + 1).map_or(0.0, |&next| (from + len - next).max(0.0));
                    i += 1;
                }
                want.last_mut().unwrap().push(map(&speed, v.timeline.secs));
            }
            let after = videos(&j);
            assert_eq!(after.len(), before.len());
            for (v, w) in after.iter().zip(&want) {
                let got: Vec<f64> = v.timeline.kills.iter().map(|k| k.at).chain([v.timeline.secs]).collect();
                assert_eq!(got.len(), w.len());
                for (a, b) in got.iter().zip(w) { assert!((a - b).abs() < 0.002, "{merge} {group} {slowmo} {insert}: {got:?} {w:?}"); }
            }
        }
    }

    #[test]
    fn picture_start_is_read() {
        assert_eq!(first_pts("#software: x\n#tb 0: 1/15360\n#media_type 0: video\n0,        256,        384,      128,   1000, 0x1\n"), Some(0.025));
        assert_eq!(first_pts(""), None);
    }

    // Assembles the last recording again with a track under it, without CS2.
    // CLIPFORGE_TEST_JOB=<job json>, its "out" has a copy of .clipforge_last
    #[test]
    #[ignore]
    fn last_recording_with_a_track() {
        let read = || -> Job { serde_json::from_str(&fs::read_to_string(std::env::var("CLIPFORGE_TEST_JOB").unwrap()).unwrap()).unwrap() };
        let (j, mut fitted) = (read(), read());
        let dir = std::env::temp_dir().join("clipforge_track_test");
        fs::create_dir_all(&dir).unwrap();
        place_track(&mut fitted, &crate::rec::ffmpeg::find(&j.hlae).unwrap(), &dir).unwrap();
        let t = j.track.clone().unwrap();
        let pcm = crate::music::load::decode(&crate::rec::ffmpeg::find(&j.hlae).unwrap(), &t.path).unwrap();
        let rhythm = crate::music::load::rhythm(&t.path, &pcm);
        for v in videos(&j) {
            let f = crate::music::fit::fit(&rhythm, &v.timeline);
            println!("track from {:.4}, off the beat ms {:?}", f.offset, f.kills.iter().map(|k| ((k.off * 1e4).round() / 10.0, k.div, k.drop)).collect::<Vec<_>>());
        }
        for v in videos(&fitted) { println!("{:.3} s, kills {:?}", v.timeline.secs, v.timeline.kills.iter().map(|k| (k.at * 1000.0).round() / 1000.0).collect::<Vec<_>>()); }
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let t = std::time::Instant::now();
        start_render(std::sync::Arc::new(move |e| { let _ = tx.lock().unwrap().send(e); }), j).unwrap();
        for e in rx {
            match e {
                crate::rec::host::Ev::Done(d) => { println!("done {d} in {:?}", t.elapsed()); break; }
                crate::rec::host::Ev::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }

    #[test]
    fn replay_runs_past_the_death() {
        let j = job(false);
        assert_eq!(replays(&j.clips[0]), vec![(2000 - 64 - 77, 2000 - 64 + REPLAY_TAIL, 7)]);
    }

    #[test]
    fn replay_voice_on_keeps_voice() {
        let (_, _, files) = build_cfg(&job(true), 60, Path::new("w"), Path::new("cfg"));
        assert!(!file(&files, "cf_0_rep0").contains("tv_listen_voice"));
        assert!(!file(&files, "cf_0_e").contains("tv_listen_voice"));
    }
}

#[cfg(test)]
mod group_tests {
    use super::*;

    #[test]
    fn same_round_and_kills_get_separate_files() {
        let dir = std::env::temp_dir().join("cf_unique_name_test_none");
        let mut names = HashSet::new();
        let a = unique_name(dir.join("x R07 3K.mp4"), &mut names);
        let b = unique_name(dir.join("x R07 3K.mp4"), &mut names);
        let c = unique_name(dir.join("x R07 3K.mp4"), &mut names);
        assert_eq!(a, dir.join("x R07 3K.mp4"));
        assert_eq!(b, dir.join("x R07 3K (2).mp4"));
        assert_eq!(c, dir.join("x R07 3K (3).mp4"));
    }

    #[test]
    fn runs_join_only_consecutive_parts_of_one_group() {
        let info = [(None, 1, 1), (Some(1), 5, 1), (Some(1), 5, 2), (None, 6, 2), (Some(4), 9, 1), (Some(4), 9, 1), (Some(4), 9, 1)];
        assert_eq!(group_runs(&info), vec![0..1, 1..3, 3..4, 4..7]);
        assert_eq!(group_runs(&[]), Vec::<std::ops::Range<usize>>::new());
    }
}
