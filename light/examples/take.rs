//! Lights a kept recording without the game:
//! take <ffmpeg> <take folder> <map.bin> <map name> <WxH> <fps> <step> <wet 0|1> <events.json|-> <out.mp4> [pitch,yaw,r,g,b]
use clipforge_light::{Event, Input, Light, Map, Sun, What, cams, lamps};
use std::path::{Path, PathBuf};

fn stream(d: &Path, name: &str) -> PathBuf {
    std::fs::read_dir(d.join(name)).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "mp4" || x == "mkv")).unwrap()
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let d = PathBuf::from(&a[1]);
    let cam = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "cam")).unwrap();
    let cams = cams(&std::fs::read_to_string(cam).unwrap());
    #[derive(serde::Deserialize)]
    struct E {
        k: What,
        t: f64,
        e: f64,
        p: [f32; 3],
    }
    let events: Vec<Event> = std::fs::read_to_string(&a[8]).map(|s| serde_json::from_str::<Vec<E>>(&s).unwrap()).unwrap_or_default().into_iter().map(|e| Event { what: e.k, from: e.t, till: e.e, at: e.p }).collect();
    let (w, h) = a[4].split_once('x').unwrap();
    let sun = a.get(10).map_or(Sun::default(), |s| {
        let v: Vec<f32> = s.split(',').map(|x| x.parse().unwrap()).collect();
        Sun { pitch: v[0], yaw: v[1], color: [v[2], v[3], v[4]], shines: true }
    });
    let t = std::time::Instant::now();
    let map = Map::open(Path::new(&a[2])).unwrap();
    let mut l = Light::new(&map, &sun, lamps(&a[3]), (w.parse().unwrap(), h.parse().unwrap()), a[7] == "1", false).unwrap();
    println!("ready in {:.1} s", t.elapsed().as_secs_f64());
    let (fps, step) = (a[5].parse().unwrap(), a[6].parse().unwrap());
    let enc: Vec<String> = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "14", "-pix_fmt", "yuv420p"].map(String::from).to_vec();
    // without the picture with the interface the clean one is taken twice
    let video = Some(d.join("video.mp4")).filter(|v| v.exists()).unwrap_or_else(|| stream(&d, "cfclean"));
    let i = Input { ff: Path::new(&a[0]), screen: &video, clean: &stream(&d, "cfclean"), depth: &stream(&d, "cfdepth"), cams: &cams, events: &events, fps, step, enc: &enc };
    // FRAMES: how many of them, from the start
    let most = std::env::var("FRAMES").ok().and_then(|x| x.parse::<f64>().ok()).unwrap_or(f64::MAX);
    let done = std::cell::Cell::new(0.0);
    println!("{:?}", l.run(&i, Path::new(&a[9]), None, &|f| done.set(f * cams.len() as f64), &|| done.get() >= most));
}
