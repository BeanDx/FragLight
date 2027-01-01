//! "Real light": a recording gets new sun light, lamps, fire, haze and, if wanted, puddles after rain. The pass itself
//! is the clipforge-light crate; here is what it needs from the game and the demo, and its place in the render.
use super::render::codec_args;
use clipforge_light::{Event, Input, Light, Map, Sun, What, cams, lamps};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The recording in the new light next to the raw one: with the interface and without it
pub const LIT: &str = "video_lit.mp4";
pub const BARE: &str = "video_lit_clean.mp4";
/// Every second frame is enough from this many of them a second: the result has at least this
const ENOUGH: u32 = 360;
/// The picture is this much behind the demo, shots a little more
const LATE: f64 = 0.023;
const LATE_SHOT: f64 = 0.008;
const TICK: f64 = 64.0;

/// Where a demo was played and what shines in it
#[derive(Serialize, Deserialize, Clone)]
pub struct Scene {
    pub map: PathBuf,
    pub name: String,
    pub sun: Sun,
    pub events: Vec<Burst>,
}

/// An event of the demo, in ticks
#[derive(Serialize, Deserialize, Clone)]
pub struct Burst {
    k: What,
    t: f64,
    e: f64,
    p: [f32; 3],
}

/// Everything the light of a demo needs. Takes a minute or two the first time a map is seen.
pub fn scene(cs2: &str, demo: &str, stage: &dyn Fn(&str)) -> Result<Scene, String> {
    let name = crate::archive::demo_map(Path::new(demo));
    let map = crate::scene3d::map_file(cs2, &name, stage)?;
    let sun = crate::scene3d::sun(cs2, &name).unwrap_or_else(|e| {
        log::warn!("light: no sun of {name}: {e}");
        Sun::default()
    });
    stage(t!("looking for fire and shots in the demo..."));
    let events = serde_json::from_str(&crate::node::run("light.cjs", &[demo])?).map_err(|e| e.to_string())?;
    Ok(Scene { map, name, sun, events })
}

/// How the recording is made and what of it is wanted
pub struct Want<'a> {
    pub ff: &'a Path,
    pub size: (u32, u32),
    /// of the recording and of the finished video
    pub rec_fps: u32,
    pub fps: u32,
    /// the finished video needs this many times more frames at least
    pub least: u32,
    pub rain: bool,
    /// the picture without the interface is needed as well: lyrics go between the two
    pub bare: bool,
    pub gpu: Option<&'a str>,
}

/// Every which frame of the recording gets the light
pub fn step(w: &Want) -> u32 {
    if w.bare {
        return 1;
    }
    let mult = w.rec_fps / w.fps.max(1);
    (1..=mult.max(1)).rev().find(|s| mult.is_multiple_of(*s) && w.rec_fps.is_multiple_of(*s) && mult / s >= w.least && w.rec_fps / s >= ENOUGH).unwrap_or(1)
}

/// The light of the map that was needed last stays on the graphics card
#[derive(Default)]
pub struct Studio {
    ready: Option<(PathBuf, Light)>,
}

impl Studio {
    /// Writes LIT (and BARE) into the folder of a take. `start`: the tick its recording started at. Gives back the
    /// frames a second of the result.
    pub fn take(&mut self, d: &Path, streams: (&Path, &Path), s: &Scene, start: u32, w: &Want, on: &dyn Fn(f64), stop: &dyn Fn() -> bool) -> Result<u32, String> {
        // the graphics card answers an error with a panic: then the clip stays as the game drew it
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.light(d, streams, s, start, w, on, stop)));
        let r = r.unwrap_or_else(|e| Err(e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()));
        if r.is_err() {
            self.ready = None;
            let _ = std::fs::remove_file(d.join(LIT));
            let _ = std::fs::remove_file(d.join(BARE));
        }
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn light(&mut self, d: &Path, (clean, depth): (&Path, &Path), s: &Scene, start: u32, w: &Want, on: &dyn Fn(f64), stop: &dyn Fn() -> bool) -> Result<u32, String> {
        let file = std::fs::read_dir(d).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "cam")).ok_or("no camera file")?;
        let cams = cams(&std::fs::read_to_string(file).map_err(|e| e.to_string())?);
        let first = cams.first().ok_or("the camera file is empty")?;
        if self.ready.as_ref().is_none_or(|(m, _)| *m != s.map) {
            self.ready = None;
            let map = Map::open(&s.map)?;
            self.ready = Some((s.map.clone(), Light::new(&map, &s.sun, lamps(&s.name), w.size, w.rain, w.bare)?));
        }
        let Some((_, light)) = &mut self.ready else { return Err(String::new()) };
        let events = on_clock(&s.events, first.time - start as f64 / TICK);
        let step = step(w);
        let (lit, bare) = (d.join(LIT), d.join(BARE));
        let mut run = |enc: Vec<String>| {
            let i = Input { ff: w.ff, screen: &d.join("video.mp4"), clean, depth, cams: &cams, events: &events, fps: w.rec_fps, step, enc: &enc };
            light.run(&i, &lit, w.bare.then_some(&bare), on, stop)
        };
        let cpu = || ["-c:v", "libx264", "-preset", "veryfast", "-crf", "13", "-pix_fmt", "yuv420p"].map(String::from).to_vec();
        let made = match w.gpu {
            // the clip matters more than speed
            Some(g) => run(codec_args(Some(g), 14)).or_else(|e| if stop() { Err(e) } else { run(cpu()) }),
            None => run(cpu()),
        }?;
        log::info!("light: {} frames in {:.1} s", made.frames, made.secs);
        Ok(w.rec_fps / step)
    }
}

/// Events on the clock of the camera file: it runs with the demo, `shift` apart from it
fn on_clock(list: &[Burst], shift: f64) -> Vec<Event> {
    list.iter()
        .map(|b| {
            let late = shift + LATE + if b.k == What::Shot { LATE_SHOT } else { 0.0 };
            Event { what: b.k, from: b.t / TICK + late, till: b.e / TICK + late, at: b.p }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn want(rec_fps: u32, fps: u32, least: u32, bare: bool) -> Want<'static> {
        Want { ff: Path::new(""), size: (1920, 1080), rec_fps, fps, least, rain: false, bare, gpu: None }
    }

    #[test]
    fn frames_are_skipped_only_when_there_are_plenty() {
        assert_eq!(step(&want(720, 60, 1, false)), 2);
        assert_eq!(step(&want(960, 60, 1, false)), 2);
        assert_eq!(step(&want(360, 60, 1, false)), 1);
        assert_eq!(step(&want(60, 60, 1, false)), 1);
        // 120 a second: six frames in one, three are left for the slow motion
        assert_eq!(step(&want(720, 120, 3, false)), 2);
        assert_eq!(step(&want(720, 240, 3, false)), 1);
        // the lyrics go frame by frame with the camera
        assert_eq!(step(&want(720, 60, 1, true)), 1);
    }

    #[test]
    fn events_go_with_the_camera() {
        let b = |k| Burst { k, t: 640.0, e: 704.0, p: [0.0; 3] };
        let e = on_clock(&[b(What::Fire), b(What::Shot)], 100.0);
        assert!((e[0].from - 110.023).abs() < 1e-9 && (e[0].till - 111.023).abs() < 1e-9);
        assert!((e[1].from - 110.031).abs() < 1e-9);
    }
}
