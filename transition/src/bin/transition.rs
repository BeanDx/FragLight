// The transitions without the app, for trying things out:
// transition [options] <cs2> <csgo> <data> <out.mp4> <frames> <style:start:recorded:length> ...
//   :stop behind a style lets the time stand still
//   --reverse  --fps=60  --blur=2.5  --size=1280x720  --music=<wav>  --codec="<arguments of ffmpeg>"
//   --split=<enter>:<leave>:<at>/<degrees>,<at>/<degrees>
use clipforge_transition::{Args, Span, Split, Switch, Turn, run};
use std::sync::atomic::AtomicBool;

fn switch(s: &str) -> Option<Switch> {
    let v: Vec<&str> = s.split(':').collect();
    let style = serde_json::from_value(v.first()?.to_string().into()).ok()?;
    let num = |i: usize| v.get(i)?.parse::<usize>().ok();
    Some(Switch { style, span: Span { start: num(1)?, rec: num(2)?, len: num(3)?, stop: v.get(4) == Some(&"stop") } })
}

fn split(s: &str) -> Option<Split> {
    let v: Vec<&str> = s.split(':').collect();
    let turn = |s: &str| s.split_once('/').and_then(|(a, b)| Some(Turn { at: a.parse().ok()?, len: 50, by: b.parse().ok()? }));
    let turns = v.get(2)?.split(',').map(turn).collect::<Option<_>>()?;
    Some(Split { enter: (v[0].parse().ok()?, 45), leave: (v.get(1)?.parse().ok()?, 45), turns })
}

fn parse(all: Vec<String>) -> Option<Args> {
    let (options, v): (Vec<String>, Vec<String>) = all.into_iter().partition(|s| s.starts_with("--"));
    let option = |n: &str| options.iter().find_map(|o| o.strip_prefix("--")?.strip_prefix(n)?.strip_prefix('=').map(String::from));
    let size = option("size").unwrap_or("1280x720".into());
    let (w, h) = size.split_once('x')?;
    let codec = option("codec").unwrap_or("-c:v libx264 -crf 16 -preset fast".into());
    Some(Args {
        cs2: v.first()?.into(),
        csgo: v.get(1)?.into(),
        data: v.get(2)?.into(),
        out: v.get(3)?.into(),
        ffmpeg: std::env::var_os("FFMPEG").unwrap_or("ffmpeg".into()).into(),
        fps: option("fps").map_or(Some(60.0), |s| s.parse().ok())?,
        frames: v.get(4)?.parse().ok()?,
        switches: v[5..].iter().map(|s| switch(s)).collect::<Option<_>>()?,
        split: match option("split") {
            Some(s) => Some(split(&s)?),
            None => None,
        },
        blur: option("blur").map_or(Some(2.5), |s| s.parse().ok())?,
        out_size: (w.parse().ok()?, h.parse().ok()?),
        encoder: codec.split_whitespace().map(String::from).collect(),
        reverse: options.iter().any(|o| o == "--reverse"),
        music: option("music").map(Into::into),
        game: 1.0,
    })
}

fn main() -> Result<(), String> {
    let a = parse(std::env::args().skip(1).collect())
        .ok_or("transition [options] <cs2> <csgo> <data> <out.mp4> <frames> <style:start:recorded:length> ...")?;
    let t = std::time::Instant::now();
    run(
        &a,
        &|n, all| {
            if n % 60 == 0 || n == all {
                eprintln!("{n}/{all}  {:.1} s", t.elapsed().as_secs_f32())
            }
        },
        &AtomicBool::new(false),
    )
}
