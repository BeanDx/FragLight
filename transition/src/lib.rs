// Turns the picture of one game into the picture of another one: the same moment, recorded in CS2 and in CS:GO with
// the same camera. Before the transition the video shows CS2, after it CS:GO, or the other way round. The game that
// comes first is side 0 everywhere, the other one side 1. In between the map is cut into pieces
// that slide away from top to bottom, pulled by X/Y/Z arrows, and the pieces of the other game fall into their places;
// the HUD changes in the same way.
//
// A recording is a folder with cam.csv, audio.wav and numbered pictures (%05d.png, the number is the frame):
//   hud/                    what the player sees, for the frames outside of the transition
//   color/ depth/           clean picture and depth (depth/meta.json) in the transition and a few frames around it
//   hudlayer/ or hudlinear/ the HUD alone, for the same frames: straight alpha, or linear light with the transparency
use rayon::prelude::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

mod blur;
mod build;
mod clock;
mod compose;
mod drift;
mod effects;
mod encode;
mod fx;
mod gizmo;
mod gpu;
mod hud;
mod io;
mod plan;
mod prep;
mod sched;
mod seg;
mod sound;
mod split;
mod style;

pub use clock::{Clock, Span};
pub use encode::sound_codec;
pub use style::Style;

/// One change of the games. The frames of `span` have clean pictures, depth and the HUD apart in both recordings, sharp
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Switch {
    pub span: Span,
    pub style: Style,
}

/// The line between the two games turns around the middle of the picture
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    /// first frame of the video and number of frames
    pub at: usize,
    pub len: usize,
    /// degrees, against the clock
    pub by: f32,
}

/// Both games at the same time. At first the one that comes first fills the picture, then the other one is pushed in
/// from the right, and at the end that one fills the picture alone. Both recordings need clean/ (motion blurred
/// pictures without the HUD) and the HUD apart for every frame of the clip
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    /// first frame and length
    pub enter: (usize, usize),
    /// the last one: the line leaves the picture
    pub leave: (usize, usize),
    pub turns: Vec<Turn>,
}

pub struct Args {
    /// the two recordings
    pub cs2: PathBuf,
    pub csgo: PathBuf,
    /// exported demo data: players and kills
    pub data: PathBuf,
    /// finished video
    pub out: PathBuf,
    pub ffmpeg: PathBuf,
    /// recorded frames of the whole clip
    pub frames: usize,
    /// frames per second of the recordings and the video, a multiple of 60
    pub fps: f32,
    /// changes of the games, one behind the other
    pub switches: Vec<Switch>,
    /// instead of them
    pub split: Option<Split>,
    /// the picture is stretched to this size
    pub out_size: (u32, u32),
    /// Motion blur: exposure in frames, 0 = off. The frames outside of the switches already have it
    pub blur: f32,
    /// codec arguments for ffmpeg
    pub encoder: Vec<String>,
    /// false: the clip begins in CS2, true: in CS:GO
    pub reverse: bool,
    /// sound that goes on through the whole video, already as loud as it should be
    pub music: Option<PathBuf>,
    /// loudness of the games, 1 = as recorded
    pub game: f32,
}

impl Args {
    /// the recordings in the order in which they are seen
    fn dirs(&self) -> [&Path; 2] {
        if self.reverse { [&self.csgo, &self.cs2] } else { [&self.cs2, &self.csgo] }
    }

    /// the time of the finished video
    pub fn clock(&self) -> Clock {
        Clock::new(&self.switches.iter().map(|s| s.span).collect::<Vec<_>>()).with_fps(self.fps)
    }

    /// frames of the finished video
    pub fn length(&self) -> usize {
        self.frames + self.switches.iter().map(|s| s.span.len).sum::<usize>() - self.switches.iter().map(|s| s.span.rec).sum::<usize>()
    }
}

/// Everything closer than this may belong to the weapon
const WEAPON_CS2: f32 = 10.0;
const WEAPON_CSGO: f32 = 42.0;
/// frames that are read at the same time
const BATCH: usize = 6;

type Put<'a> = &'a mut (dyn FnMut(&[u8]) -> Result<(), String> + Send);

fn halt(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::SeqCst) { Err("Stopped".into()) } else { Ok(()) }
}

/// Makes the video (blocking). `progress` gets the finished frames and their number
pub fn run(a: &Args, progress: &(dyn Fn(u64, u64) + Sync), stop: &AtomicBool) -> Result<(), String> {
    let sound = a.out.with_extension("mix.wav");
    let res = catch_unwind(AssertUnwindSafe(|| render(a, &sound, progress, stop)));
    let _ = std::fs::remove_file(&sound);
    let res = res.unwrap_or_else(|_| Err("the transition could not be calculated for this moment".into()));
    if res.is_err() {
        let _ = std::fs::remove_file(&a.out);
    }
    res
}

/// One change of the games: side 0 is the one that goes, side 1 the one that comes. Frames of the video
struct Window<'a> {
    a: &'a Args,
    sides: [&'a io::Side; 2],
    src: [&'a hud::Src; 2],
    dirs: [&'a Path; 2],
    rep: &'a io::Replay,
    start: usize,
    len: usize,
    style: Style,
    /// the time stands still during it
    frozen: bool,
}

impl Window<'_> {
    fn end(&self) -> usize {
        self.start + self.len
    }

    /// frames around the transition that can lend their picture to the motion blur, first and last
    fn margin(&self) -> (usize, usize) {
        let there = |k: &usize| {
            let file = |s: usize| self.src[s].files(self.dirs[s], *k, true).iter().take(2).all(|p| p.exists());
            (0..2).all(|s| self.sides[s].has_cam(*k) && file(s))
        };
        let most = (4.0 * self.a.fps / io::FPS) as usize;
        let (first, last) = (self.start, self.end() - 1);
        let before = (first.saturating_sub(most)..first).rev().take_while(there).count();
        (first - before, last + (last + 1..=last + most).take_while(there).count())
    }

    /// how much narrower things are drawn, because the picture gets stretched afterwards
    fn squash(&self) -> f32 {
        (self.sides[0].w as f32 / self.sides[0].h as f32) / self.wide()
    }

    /// width of the finished video for its height
    fn wide(&self) -> f32 {
        self.a.out_size.0 as f32 / self.a.out_size.1 as f32
    }
}

/// all files that are needed have to be there before the work begins
fn check(list: &[Window], outside: &[(usize, std::ops::Range<usize>)], src: &[hud::Src; 2], dirs: [&Path; 2]) -> Result<(), String> {
    let mut need: Vec<PathBuf> = dirs.map(|d| d.join("audio.wav")).to_vec();
    for w in list {
        for s in 0..2 {
            // the plan also looks at the first frame after the transition
            for k in w.start..=w.end() {
                need.extend(w.src[s].files(w.dirs[s], k, true));
                if !w.sides[s].has_cam(k) {
                    return Err(format!("no camera for frame {k} in {}", w.dirs[s].display()));
                }
            }
        }
    }
    need.extend(outside.iter().flat_map(|(s, r)| r.clone().flat_map(|k| src[*s].files(dirs[*s], k, false))));
    let there = |p: &PathBuf| std::fs::metadata(p).is_ok_and(|m| m.len() > 0);
    let missing: Vec<&PathBuf> = need.par_iter().filter(|p| !there(p)).collect();
    match missing.first() {
        Some(p) => Err(format!("{} files are missing or empty, the first one is {}", missing.len(), p.display())),
        None => Ok(()),
    }
}

/// what a transition needs before its first frame
enum Ready {
    Build(Box<build::Ready>),
    Fx(fx::Ready),
}

fn render(a: &Args, sound: &Path, progress: &(dyn Fn(u64, u64) + Sync), stop: &AtomicBool) -> Result<(), String> {
    if let Some(s) = &a.split {
        return split::render(a, s, sound, progress, stop);
    }
    let mut free = 0;
    for s in &a.switches {
        if s.span.len < 2 * if s.span.stop { s.span.rec } else { 1 } || s.span.rec < 1 || s.span.start < free || s.span.start + s.span.rec >= a.frames {
            return Err("the transition does not fit into the clip".into());
        }
        free = s.span.start + s.span.rec
    }
    let clock = Arc::new(a.clock());
    let cs2 = io::Side::open(&a.cs2, WEAPON_CS2, clock.clone())?;
    let mut csgo = io::Side::open(&a.csgo, WEAPON_CSGO, clock.clone())?;
    let (w, h) = (cs2.w, cs2.h);
    if (csgo.w, csgo.h) != (w, h) {
        return Err(format!("the two recordings have different sizes: {w}x{h} and {}x{}", csgo.w, csgo.h));
    }
    let dirs = a.dirs();
    let src = dirs.map(|d| hud::source(d, clock.clone()));
    let rep = io::Replay::open(&a.data, clock.clone())?;
    let starts: Vec<usize> = a.switches.iter().map(|s| clock.video(s.span.start as f32).round() as usize).collect();
    if let Some((s, start)) = a.switches.first().zip(starts.first()).filter(|_| !csgo.radial) {
        let look = |k: usize| Ok::<_, String>(io::looks_radial(&cs2.load(k)?, &csgo.load(k)?));
        let votes = [0, s.span.len / 2, s.span.len - 1].into_par_iter().map(|i| look(start + i)).collect::<Result<Vec<_>, _>>()?;
        csgo.radial = votes.into_iter().filter(|v| *v).count() >= 2;
    }
    let sides = if a.reverse { [&csgo, &cs2] } else { [&cs2, &csgo] };
    let list: Vec<Window> = a
        .switches
        .iter()
        .zip(&starts)
        .enumerate()
        .map(|(i, (s, start))| {
            let (x, y) = (i % 2, 1 - i % 2);
            Window {
                a,
                sides: [sides[x], sides[y]],
                src: [&src[x], &src[y]],
                dirs: [dirs[x], dirs[y]],
                rep: &rep,
                start: *start,
                len: s.span.len,
                style: s.style,
                frozen: s.span.stop,
            }
        })
        .collect();
    // the stretches in which one game is seen alone
    let frames = a.length();
    let ends = std::iter::once(0).chain(list.iter().map(Window::end));
    let begins = list.iter().map(|w| w.start).chain([frames]);
    let outside: Vec<_> = ends.zip(begins).enumerate().map(|(i, (a, b))| (i % 2, a..b)).collect();
    check(&list, &outside, &src, dirs)?;
    halt(stop)?;

    let ready = list
        .iter()
        .map(|w| match w.style {
            s if s.arrows() => Ok(Ready::Build(Box::new(build::Ready::new(w, &|| halt(stop))?))),
            _ => Ok(Ready::Fx(fx::Ready::new(w)?)),
        })
        .collect::<Result<Vec<_>, String>>()?;
    let heard = |(w, r): (&Window, &Ready)| {
        let hits = if let Ready::Build(b) = r { b.plan.hits() } else { vec![] };
        sound::Change { start: w.start, len: w.len, style: w.style, hits }
    };
    sound::Mix {
        ffmpeg: &a.ffmpeg,
        sides: [&dirs[0].join("audio.wav"), &dirs[1].join("audio.wav")],
        clock: &clock,
        changes: list.iter().zip(&ready).map(heard).collect(),
        air: vec![],
        frames,
        music: a.music.as_deref(),
        game: a.game as f64,
        shares: None,
    }
    .write(sound)?;
    halt(stop)?;

    let mut card = gpu::Gpu::new(w as u32, h as u32)?;
    let effects = fx::Fx::new(&card, w as u32, h as u32);
    card.check()?;
    let mut video = encode::Encoder::start(&a.ffmpeg, (w, h), a.fps, a.out_size, sound, &a.encoder, &a.out)?;
    let mut n = 0;
    let mut put = |f: &[u8]| {
        halt(stop)?;
        video.frame(f)?;
        n += 1;
        progress(n, frames as u64);
        Ok::<_, String>(())
    };
    for (i, (s, r)) in outside.into_iter().enumerate() {
        for c in r.collect::<Vec<_>>().chunks(2 * BATCH) {
            for f in c.par_iter().map(|k| src[s].outside(dirs[s], *k, w, h)).collect::<Result<Vec<_>, _>>()? {
                put(&f)?
            }
        }
        if let Some((w, r)) = list.get(i).zip(ready.get(i)) {
            match r {
                Ready::Build(b) => build::draw(w, b, &mut card, &mut put, stop)?,
                Ready::Fx(r) => fx::draw(w, r, &card, &effects, &mut put, stop)?,
            }
        }
    }
    video.finish()
}
