//! Lyrics of the track inside a recorded clip: words painted on the walls of the map as they are sung, and one word
//! over the whole screen on a kill. Works on what the game recorded besides the picture: the picture without the
//! interface, how far everything is (depth) and where the camera was at every frame.
mod draw;
mod layout;
mod place;

use crate::cinecam::{V3, add, len, mul, sub};
use crate::music::words::Word;
use crate::rec::render::{codec_args, no_window};
use draw::{Block, Look, Pic, lum, smooth};
use layout::{Group, HIT, Hit, Shot};
use place::{Cam, FAR, Place, STEP, Taken, View};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};

/// Names of the extra streams and how the game writes them
pub const CLEAN: &str = "cfclean";
pub const DEPTH: &str = "cfdepth";

pub struct Input<'a> {
    pub ff: &'a Path,
    pub video: &'a Path,
    pub clean: &'a Path,
    pub depth: &'a Path,
    /// camera file of HLAE
    pub cam: &'a Path,
    pub fps: f64,
    /// the finished size
    pub w: usize,
    pub h: usize,
    /// (from, to, speed) of the recording in the order of the finished clip
    pub segs: &'a [(f64, Option<f64>, f64)],
    /// seconds of the recording where the picture jumps
    pub edges: &'a [f64],
    /// where the clip itself ends in the recording, the rest is replays and the like
    pub main_to: f64,
    /// seconds of the recording
    pub kills: &'a [f64],
    /// the camera flies until here
    pub fly: Option<f64>,
    pub words: &'a [Word],
    /// second of the song at the start of the finished clip
    pub song: f64,
    pub gpu: Option<&'a str>,
}

/// A group on its place
struct Set {
    group: Group,
    block: Block,
    place: Place,
    look: Look,
}

struct Kill {
    hit: Hit,
    block: Block,
    aim: V3,
}

/// Everything known before the first frame is painted
struct Plan {
    fps: f64,
    w: usize,
    h: usize,
    cams: Vec<Cam>,
    shots: Vec<Shot>,
    sets: Vec<Set>,
    kills: Vec<Kill>,
    /// the flight ends at this frame, the weapon comes in from below before it: its picture and where it is
    fly: usize,
    gun: Option<(Pic, Vec<f32>)>,
}

fn cams(file: &Path) -> Option<Vec<Cam>> {
    let s = std::fs::read_to_string(file).ok()?;
    let rows = s.split_once("DATA")?.1.lines().filter_map(|l| {
        let v: Vec<f64> = l.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        (v.len() >= 8).then(|| Cam::new([v[1], v[2], v[3], v[4], v[5], v[6], v[7]]))
    });
    Some(rows.collect())
}

/// Raw frames of a video through ffmpeg
struct Frames {
    child: Child,
    size: usize,
}

impl Frames {
    fn open(ff: &Path, file: &Path, before: &[String], filter: &str, fmt: &str, size: usize) -> Option<Frames> {
        let mut c = Command::new(ff);
        c.args(["-hide_banner", "-loglevel", "error", "-nostdin"]).args(before).arg("-i").arg(file);
        c.args(["-an", "-fps_mode", "passthrough", "-vf", filter, "-pix_fmt", fmt, "-f", "rawvideo", "-"]).stdout(Stdio::piped()).stderr(Stdio::null());
        no_window(&mut c);
        Some(Frames { child: c.spawn().ok()?, size })
    }

    fn next(&mut self) -> Option<Vec<u8>> {
        let mut b = vec![0; self.size];
        self.child.stdout.as_mut()?.read_exact(&mut b).ok()?;
        Some(b)
    }

    fn all(mut self) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| self.next()).collect()
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn even(v: f64) -> usize {
    (v / 2.0).round() as usize * 2
}

/// Moves the cuts to where the camera really jumped last: a seek takes the game a few frames
fn snap(edges: &[f64], cams: &[Cam], fps: f64) -> Vec<f64> {
    let jump = |i: usize| len(sub(cams[i].at, cams[i - 1].at)) + 100.0 * len(sub(cams[i].fwd, cams[i - 1].fwd));
    edges
        .iter()
        .map(|&e| {
            let (a, b) = (((e - 0.2) * fps).max(1.0) as usize, (((e + 0.2) * fps) as usize + 1).min(cams.len()));
            (a..b).rev().find(|&i| jump(i) > 25.0).map_or(e, |i| i as f64 / fps)
        })
        .collect()
}

impl Plan {
    fn new(i: &Input) -> Option<Plan> {
        let cams = cams(i.cam)?;
        let rec_len = cams.len() as f64 / i.fps;
        let shots = layout::shots(i.segs, &snap(i.edges, &cams, i.fps), i.main_to + 0.25, rec_len, i.song);
        let to_song = |t: f64| shots.iter().flat_map(|s| &s.parts).find(|p| t >= p.0 && t < p.1).map(|p| p.3 + (t - p.0) / p.2);
        let kills: Vec<f64> = i.kills.iter().filter_map(|&k| to_song(k)).collect();
        let (groups, hits) = layout::split(i.words, &shots, &kills);

        // a small copy of the depth, a dozen frames a second
        let every = (i.fps / 12.0).round().max(1.0) as usize;
        let (dw, dh) = (640, even(640.0 * i.h as f64 / i.w as f64));
        let (cw, ch) = (160, even(160.0 * i.h as f64 / i.w as f64));
        let pick = format!("select=not(mod(n\\,{every}))");
        let depth = Frames::open(i.ff, i.depth, &[], &format!("{pick},scale={dw}:{dh}:flags=neighbor"), "gray", dw * dh)?.all();
        if depth.is_empty() {
            return None;
        }
        let frame = |shot: &Shot, song: f64| ((shot.rec(song) * i.fps) as usize).min(cams.len() - 1);
        let mut sets: Vec<Set> = Vec::new();
        for g in groups {
            let Some(block) = Block::new(&g.rows) else { continue };
            let shot = &shots[g.shot];
            let views: Vec<View> = (0..9)
                .map(|k| {
                    // the depth picture and the camera of the same frame
                    let at = g.from + (g.till - g.from - 0.1) * k as f64 / 8.0;
                    let n = (frame(shot, at) / every).min(depth.len() - 1);
                    View { at, cam: cams[(n * every).min(cams.len() - 1)], depth: &depth[n], w: dw, h: dh, radar: i.fly.is_none_or(|f| (n * every) as f64 / i.fps >= f) }
                })
                .collect();
            let taken: Vec<Taken> = sets.iter().filter(|s| s.group.shot == g.shot && s.group.till > g.from - 0.05 && s.group.from < g.till).map(|s| Taken { place: s.place, wide: (s.block.w / s.block.h) as f64, till: s.group.till }).collect();
            let Some(place) = place::find((block.w / block.h) as f64, g.rows.len(), &views, &taken) else {
                log::info!("lyrics: no place for {:?}", g.rows.iter().map(|r| &r.text).collect::<Vec<_>>());
                continue;
            };
            sets.push(Set { group: g, block, place, look: Look::Light });
        }
        // what color the walls are: one picture per group, a few at a time
        let next = Mutex::new(sets.iter_mut());
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while let Some(x) = next.lock().ok().and_then(|mut n| n.next()) {
                        let n = frame(&shots[x.group.shot], x.group.from + 0.3);
                        let at = ["-ss".to_string(), format!("{:.4}", (n as f64 - 0.5).max(0.0) / i.fps)];
                        let pic = Frames::open(i.ff, i.clean, &at, &format!("scale={cw}:{ch}:flags=area"), "rgb24", cw * ch * 3).and_then(|mut f| f.next());
                        if let Some(p) = pic {
                            x.look = look(&x.place, (x.block.w / x.block.h) as f64, &cams[n], &p, cw, ch);
                        }
                        let text: Vec<&String> = x.group.rows.iter().map(|r| &r.text).collect();
                        log::info!("lyrics: {:.2} {text:?} {:?} {:.2}{}", x.group.from, x.look, x.place.score, if x.place.loose { " in the air" } else { "" });
                    }
                });
            }
        });
        let kills = hits
            .into_iter()
            .filter_map(|hit| {
                let shot = shots.iter().find(|s| s.main && hit.kill >= s.from() && hit.kill < s.to())?;
                Some(Kill { block: Block::new(std::slice::from_ref(&hit.row))?, aim: cams[frame(shot, hit.kill)].fwd, hit })
            })
            .collect();
        let (fly, gun) = match i.fly {
            Some(t) => landing(i, t),
            None => (0, None),
        };
        Some(Plan { fps: i.fps, w: i.w, h: i.h, cams, shots, sets, kills, fly, gun })
    }

    fn changes(&self, n: usize) -> bool {
        let Some((shot, s)) = self.song(n) else { return n < self.fly };
        n < self.fly
            || self.sets.iter().any(|x| x.group.shot == shot && s >= x.group.from && s < x.group.till)
            || self.shots[shot].main && self.kills.iter().any(|k| s >= k.hit.from && s < k.hit.kill + HIT)
    }

    /// Shot and second of the song at a frame; None when it doesn't get into the clip
    fn song(&self, n: usize) -> Option<(usize, f64)> {
        let t = n as f64 / self.fps + 1e-6;
        self.shots.iter().enumerate().find_map(|(i, s)| s.parts.iter().find(|p| t >= p.0 && t < p.1).map(|p| (i, p.3 + (t - p.0) / p.2)))
    }

    /// Paints a frame over the recorded one
    fn paint(&self, n: usize, screen: &mut Vec<u8>, clean: &[u8], depth: &[u8]) {
        let (w, h) = (self.w, self.h);
        let raw = Pic::from_yuv(clean, w, h);
        let mut pic = Pic { w, h, px: raw.px.clone() };
        let cam = &self.cams[n.min(self.cams.len() - 1)];
        // the interface stays on top; during the flight there's none
        let top = (n >= self.fly).then(|| Pic::from_yuv(screen, w, h));
        let ui: Option<Vec<(f32, f32)>> = top.as_ref().map(|t| t.px.iter().zip(&raw.px).map(|(a, b)| over(a, b)).collect());
        let ui = ui.filter(|u| {
            let Some(t) = &top else { return false };
            let much = everywhere(u, &t.px);
            // effects over the whole picture (ReShade): there's no telling the interface from them
            if much {
                pic.px.copy_from_slice(&t.px);
            }
            !much
        });
        let raw = Pic { w, h, px: pic.px.clone() };
        if let Some((shot, s)) = self.song(n) {
            let kill = self.kills.iter().find(|k| self.shots[shot].main && s >= k.hit.from && s < k.hit.kill + HIT);
            // the word of a kill is alone on the screen
            let others = kill.map_or(1.0, |k| if s < k.hit.kill { 1.0 - smooth(((s - k.hit.from) / 0.12) as f32) } else { smooth(((s - k.hit.kill - 0.42) / 0.2) as f32) });
            for x in self.sets.iter().filter(|x| x.group.shot == shot && s >= x.group.from && s < x.group.till) {
                let fade = smooth(((x.group.till - s) / 0.25) as f32) * others;
                if fade > 0.01 {
                    draw::world(&mut pic, depth, cam, &x.block, &x.place, x.look, s, fade);
                }
            }
            if let Some(k) = kill {
                draw::hit(&mut pic, &raw, depth, None, cam, k.aim, &k.block, k.hit.kill, s);
            }
        }
        if let (Some(u), Some(t)) = (&ui, &top) {
            for ((p, t), (k, dark)) in pic.px.iter_mut().zip(&t.px).zip(u) {
                for c in 0..3 {
                    p[c] = p[c] * dark * (1.0 - k) + t[c] * k;
                }
            }
        }
        let left = (self.fly.saturating_sub(n)) as f64 / self.fps / 0.3;
        if let Some((gun, mask)) = self.gun.as_ref().filter(|_| n < self.fly && left < 1.0) {
            let down = (smooth(left as f32) * h as f32 * 0.6) as usize;
            for y in down..h {
                for x in 0..w {
                    let (i, o) = ((y - down) * w + x, y * w + x);
                    let m = mask[i];
                    if m > 0.0 {
                        for c in 0..3 {
                            pic.px[o][c] += (gun.px[i][c] - pic.px[o][c]) * m;
                        }
                    }
                }
            }
        }
        pic.to_yuv(screen);
    }
}

/// What the interface does to a pixel: how much of it is the interface itself and how much it darkens what is
/// behind it. The dark edges of the picture and the panels are only a shadow, words stay under them.
fn over(screen: &[f32; 3], raw: &[f32; 3]) -> (f32, f32) {
    let dark = ((lum(screen) + 0.01) / (lum(raw) + 0.01)).clamp(0.45, 1.0);
    let off = (0..3).map(|i| (screen[i] - raw[i] * dark).abs()).fold(0.0, f32::max);
    (smooth((off - 0.035) / 0.07), dark)
}

/// Whether nearly the whole picture differs from the clean one. The black around a scope doesn't count:
/// it's a part of the interface like the rest.
fn everywhere(ui: &[(f32, f32)], screen: &[[f32; 3]]) -> bool {
    let (mut all, mut off) = (0, 0);
    for (u, _) in ui.iter().zip(screen).step_by(7).filter(|(_, s)| lum(s) > 0.02) {
        all += 1;
        off += (u.0 > 0.5) as usize;
    }
    off * 10 > all * 6
}

/// The first frame after the flight with the weapon on it, and the weapon itself
fn landing(i: &Input, t: f64) -> (usize, Option<(Pic, Vec<f32>)>) {
    let (from, n) = (((t - 0.1) * i.fps).max(0.0) as usize, (0.4 * i.fps) as usize);
    let cut = format!("trim=start_frame={from}:end_frame={}", from + n);
    let Some(depth) = Frames::open(i.ff, i.depth, &[], &format!("{cut},scale={}:{}:flags=neighbor", i.w, i.h), "gray", i.w * i.h).map(Frames::all) else { return (even(t * i.fps), None) };
    let gun = |d: &Vec<u8>| d.iter().step_by(5).filter(|z| **z <= 2).count() * 5 > i.w * i.h / 200;
    let Some(k) = depth.iter().position(gun) else { return ((t * i.fps).round() as usize, None) };
    // one frame later everything is surely in place
    let k = (k + 1).min(depth.len() - 1);
    let one = format!("trim=start_frame={}:end_frame={},scale={}:{}:flags=lanczos", from + k, from + k + 1, i.w, i.h);
    let pic = Frames::open(i.ff, i.clean, &[], &one, "yuv420p", i.w * i.h * 3 / 2).and_then(|mut f| f.next());
    let (w, h) = (i.w, i.h);
    let g = |x: usize, y: usize| if depth[k][y.min(h - 1) * w + x.min(w - 1)] <= 2 { 1.0 } else { 0.0 };
    let mask = (0..w * h).map(|p| { let (x, y) = (p % w, p / w); (g(x, y) * 2.0 + g(x + 1, y) + g(x.saturating_sub(1), y) + g(x, y + 1) + g(x, y.saturating_sub(1))) / 6.0 }).collect();
    (from + k - 1, pic.map(|b| (Pic::from_yuv(&b, w, h), mask)))
}

/// Red paint is read on light walls that aren't red themselves
fn look(p: &Place, wide: f64, cam: &Cam, rgb: &[u8], w: usize, h: usize) -> Look {
    let (mut sum, mut n) = ([0f32; 3], 0f32);
    for k in 0..55 {
        let (a, b) = ((k % 11) as f64 / 10.0 - 0.5, (k / 11) as f64 / 4.0 - 0.5);
        let q = add(add(p.p, mul(p.u, a * p.h * wide)), mul(p.v, b * p.h));
        let (x, y, z) = cam.see(q, w as f64, h as f64);
        if z > 10.0 && x >= 0.0 && y >= 0.0 && (x as usize) < w && (y as usize) < h {
            let i = (y as usize * w + x as usize) * 3;
            (0..3).for_each(|c| sum[c] += rgb[i + c] as f32 / 255.0);
            n += 1.0;
        }
    }
    let c = sum.map(|s| s / n.max(1.0));
    if n > 0.0 && lum(&c) > 0.36 && c[0] - c[1] < 0.16 { Look::Paint } else { Look::Light }
}

struct Task {
    n: usize,
    screen: Vec<u8>,
    clean: Option<Vec<u8>>,
    depth: Option<Vec<u8>>,
    done: SyncSender<Vec<u8>>,
}

/// Writes the recording with the words in it to `out`: same frames, the finished size. How many groups and kill words
/// there are; None when there's nothing to paint or something of the recording is missing.
pub fn compose(i: &Input, out: &Path, on: &dyn Fn(f64), stop: &dyn Fn() -> bool) -> Option<(usize, usize)> {
    let plan = Plan::new(i)?;
    if plan.sets.is_empty() && plan.kills.is_empty() && plan.fly == 0 {
        return None;
    }
    let ok = write(i, &plan, i.gpu, out, on, stop) || (i.gpu.is_some() && !stop() && write(i, &plan, None, out, on, stop));
    if !ok {
        let _ = std::fs::remove_file(out);
    }
    ok.then_some((plan.sets.len(), plan.kills.len()))
}

fn write(i: &Input, plan: &Plan, gpu: Option<&str>, out: &Path, on: &dyn Fn(f64), stop: &dyn Fn() -> bool) -> bool {
    let (w, h) = (i.w, i.h);
    let mut enc = Command::new(i.ff);
    enc.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", &format!("{w}x{h}"), "-r", &format!("{}", i.fps), "-i", "-"]);
    enc.args(match gpu {
        Some(g) => codec_args(Some(g), 14),
        None => ["-c:v", "libx264", "-preset", "veryfast", "-crf", "13", "-pix_fmt", "yuv420p"].map(String::from).to_vec(),
    });
    enc.arg(out).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    no_window(&mut enc);
    let Ok(mut enc) = enc.spawn() else { return false };
    let Some(mut sink) = enc.stdin.take() else { return false };
    let total = plan.cams.len().max(1);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(4).clamp(2, 12);
    let ok = std::thread::scope(|sc| {
        // every video is read on its own thread
        let feed = |file: PathBuf, filter: String, fmt: &'static str, size: usize| -> Receiver<Vec<u8>> {
            let (tx, rx) = sync_channel(4);
            let ff = i.ff.to_path_buf();
            sc.spawn(move || {
                let Some(mut f) = Frames::open(&ff, &file, &[], &filter, fmt, size) else { return };
                while let Some(b) = f.next() {
                    if tx.send(b).is_err() {
                        break;
                    }
                }
            });
            rx
        };
        let scaled = format!("scale={w}:{h}:flags=lanczos");
        let screens = feed(i.video.to_path_buf(), scaled.clone(), "yuv420p", w * h * 3 / 2);
        let cleans = feed(i.clean.to_path_buf(), scaled, "yuv420p", w * h * 3 / 2);
        let depths = feed(i.depth.to_path_buf(), format!("scale={w}:{h}:flags=neighbor"), "gray", w * h);
        let (jobs, take) = sync_channel::<Task>(threads);
        let take = Arc::new(Mutex::new(take));
        for _ in 0..threads {
            let take = take.clone();
            sc.spawn(move || {
                loop {
                    let Ok(t) = take.lock().map_err(drop).and_then(|r| r.recv().map_err(drop)) else { break };
                    let mut screen = t.screen;
                    if let (Some(c), Some(d)) = (&t.clean, &t.depth) {
                        plan.paint(t.n, &mut screen, c, d);
                    }
                    let _ = t.done.send(screen);
                }
            });
        }
        drop(take);
        // finished frames in their order
        let (order, ready) = sync_channel::<Receiver<Vec<u8>>>(threads * 2);
        let writer = sc.spawn(move || {
            let mut n = 0usize;
            for r in ready {
                let Ok(b) = r.recv() else { return 0 };
                if sink.write_all(&b).is_err() {
                    return 0;
                }
                n += 1;
            }
            n
        });
        let mut n = 0;
        while let Ok(screen) = screens.recv() {
            if stop() {
                break;
            }
            let (clean, depth) = (cleans.recv().ok(), depths.recv().ok());
            let paint = plan.changes(n);
            let (done, r) = sync_channel(1);
            if order.send(r).is_err() || jobs.send(Task { n, screen, clean: clean.filter(|_| paint), depth: depth.filter(|_| paint), done }).is_err() {
                break;
            }
            n += 1;
            if n % 30 == 0 {
                on((n as f64 / total as f64).min(1.0));
            }
        }
        drop((jobs, order, screens, cleans, depths));
        let wrote = writer.join().unwrap_or(0);
        wrote > 0 && wrote == n
    });
    let ended = enc.wait().is_ok_and(|s| s.success());
    ok && ended && !stop() && std::fs::metadata(out).is_ok_and(|m| m.len() > 16 * 1024)
}

/// What the game has to be told to record all that: `size` is the picture it records
pub fn streams(setting: &dyn Fn(&str, &str) -> String, video: &[String]) -> String {
    let mut c = setting("cfmapv", &format!("{} {{QUOTE}}{{AFX_STREAM_PATH}}\\video.mp4{{QUOTE}}", video.join(" ")));
    c += &setting("cfmapd", "-c:v ffv1 -pix_fmt gray {QUOTE}{AFX_STREAM_PATH}\\video.mkv{QUOTE}");
    c += &format!("mirv_streams add normal {CLEAN}\nmirv_streams edit {CLEAN} capture beforeUi\nmirv_streams edit {CLEAN} settings cfmapv\n");
    let far = STEP as u32 * 255;
    debug_assert!(far as f64 > FAR);
    c += &format!(
        "mirv_streams add depth {DEPTH}\nmirv_streams edit {DEPTH} settings cfmapd\nmirv_streams edit {DEPTH} depthMode pyramidalLinear\n\
         mirv_streams edit {DEPTH} depthVal 0\nmirv_streams edit {DEPTH} depthValMax {far}\nmirv_streams edit {DEPTH} depthChannels gray\n"
    );
    c + "mirv_streams record cam enabled 1\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_stays_and_shadows_dont_cover_words() {
        let wall = [0.8, 0.7, 0.5];
        // nothing there, the dark edge of the picture, a white number
        assert!(over(&wall, &wall).0 < 0.01);
        let (k, dark) = over(&wall.map(|c| c * 0.6), &wall);
        assert!(k < 0.05 && (dark - 0.6).abs() < 0.02);
        assert!(over(&[1.0, 1.0, 1.0], &wall).0 > 0.95);
        // the black around a scope stays black and isn't taken for an effect over the whole picture
        assert!(over(&[0.0, 0.0, 0.0], &wall).0 > 0.95);
        let see = |screen: Vec<[f32; 3]>| everywhere(&screen.iter().map(|s| over(s, &wall)).collect::<Vec<_>>(), &screen);
        assert!(!see((0..700).map(|i| if i < 550 { [0.0; 3] } else { wall }).collect()));
        assert!(see(vec![[0.4, 0.7, 0.9]; 700]));
    }
}
