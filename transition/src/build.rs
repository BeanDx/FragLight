// The transition with the arrows: the map is cut into pieces, they slide away one after another and the pieces of the
// other game fall into their places.
use crate::prep::Prep;
use crate::style::Style;
use crate::{BATCH, Put, Window, blur, compose, gpu, halt, hud, plan};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::sync_channel;

type Pair = Arc<[Prep; 2]>;

pub struct Ready {
    pub plan: plan::Plan,
    hud: Option<hud::Hud>,
}

impl Ready {
    /// `go` fails when the work has to stop
    pub fn new(w: &Window, go: &(dyn Fn() -> Result<(), String> + Sync)) -> Result<Ready, String> {
        let src = w.src.map(|s| s.clone());
        let up = w.style == Style::Raise;
        let plan = plan::Plan::new(w.sides, &src, w.rep, (w.start, w.len), up, go)?;
        go()?;
        let hud = hud::Hud::open(hud::Args {
            src,
            w: w.sides[0].w,
            h: w.sides[0].h,
            start: w.start,
            len: w.len,
            scale: plan.scale,
            weapon: plan.moves[plan.seg.weapon as usize].start,
            late: plan.late,
            up,
            kills: &w.rep.kills,
            squash: w.squash(),
        })?;
        Ok(Ready { plan, hud })
    }
}

/// draws the frames of the transition one after another
pub fn draw(w: &Window, ready: &Ready, card: &mut gpu::Gpu, put: Put, stop: &AtomicBool) -> Result<(), String> {
    let (plan, sides) = (&ready.plan, w.sides);
    let scene = compose::Scene {
        sides,
        seg: &plan.seg,
        rep: w.rep,
        moves: &plan.moves,
        quiet: &plan.quiet,
        start: w.start,
        total: w.len as f32 / w.a.fps,
        scale: plan.scale,
        squash: w.squash(),
        blur: blur::Exposure::new(w.a.blur, w.a.fps),
        range: w.margin(),
        frozen: w.frozen,
    };
    let (scene, hud) = (&scene, &ready.hud);
    // while the game stands still the camera does not, the finished pictures would not fit
    let sharp = !scene.blur.on() && !w.frozen;
    let last = scene.sources(w.end() - 1).end;
    card.clear();

    // The stages work side by side, each on its own frame. A stage that fails closes its channels, the others then end
    // by themselves.
    std::thread::scope(|sc| {
        let (to_lists, read) = sync_channel::<(usize, Pair, Option<[hud::Pic; 2]>)>(BATCH);
        let (to_card, lists) = sync_channel::<(usize, gpu::Shot, Vec<(usize, Pair)>, Pair, Option<[hud::Pic; 2]>)>(1);
        let (to_hud, drawn) = sync_channel::<(usize, Vec<u8>, Pair, Option<[hud::Pic; 2]>)>(2);
        let (to_video, done) = sync_channel::<Vec<u8>>(BATCH);

        // reading and cutting into pieces
        let reader = sc.spawn(move || -> Result<(), String> {
            let one = |k: usize| {
                let need = |s: usize| scene.needed(s, k);
                let make = |s: usize| Prep::new(sides[s], s as u32, k, scene.seg, scene.rep, &need(s));
                let layers = |h: &hud::Hud| if (w.start..w.end()).contains(&k) { h.load(k, sharp).map(Some) } else { Ok(None) };
                let (p, l) = rayon::join(|| rayon::join(|| make(0), || make(1)), || hud.as_ref().map_or(Ok(None), layers));
                Ok::<_, String>((k, Arc::new([p.0?, p.1?]), l?))
            };
            let all: Vec<usize> = (scene.sources(w.start).start..last).collect();
            for c in all.chunks(BATCH) {
                halt(stop)?;
                for q in c.par_iter().map(|k| one(*k)).collect::<Result<Vec<_>, _>>()? {
                    if to_lists.send(q).is_err() {
                        return Ok(());
                    }
                }
            }
            Ok(())
        });
        // what the graphics card gets
        let lister = sc.spawn(move || -> Result<(), String> {
            let mut have: HashMap<usize, (Pair, Option<[hud::Pic; 2]>)> = HashMap::new();
            for k in w.start..w.end() {
                let from = scene.sources(k);
                while !from.clone().all(|i| have.contains_key(&i)) {
                    let Ok((i, p, l)) = read.recv() else { return Ok(()) };
                    have.insert(i, (p, l));
                }
                have.retain(|i, _| *i >= from.start);
                let shot = scene.shot(k, &|i| have[&i].0.clone());
                let pairs = from.map(|i| (i, have[&i].0.clone())).collect();
                let layers = have.get_mut(&k).and_then(|q| q.1.take());
                if to_card.send((k, shot, pairs, have[&k].0.clone(), layers)).is_err() {
                    return Ok(());
                }
            }
            Ok(())
        });
        // the HUD over it
        let plates = sc.spawn(move || {
            for (k, mut img, p, layers) in drawn {
                if let (Some(u), Some(l)) = (hud, &layers) {
                    let t = (k - w.start) as f32 / w.a.fps;
                    u.draw(&mut img, [&p[0].f.color, &p[1].f.color], l, t, &scene.blur)
                }
                if to_video.send(img).is_err() {
                    return;
                }
            }
        });
        let writer = sc.spawn(move || done.into_iter().try_for_each(|f| put(&f)));
        let draw = || -> Result<(), String> {
            for (k, shot, pairs, here, layers) in lists {
                halt(stop)?;
                card.forget(pairs[0].0);
                pairs.iter().for_each(|(i, p)| card.upload(*i, p));
                if to_hud.send((k, card.render(&shot)?, here, layers)).is_err() {
                    break;
                }
            }
            Ok(())
        };
        let drawn = draw();
        drop(to_hud);
        let crash = || "the transition could not be calculated for this moment".to_string();
        let read = reader.join().map_err(|_| crash()).flatten();
        let listed = lister.join().map_err(|_| crash()).flatten();
        let laid = plates.join().map_err(|_| crash());
        let written = writer.join().map_err(|_| crash()).flatten();
        read.and(listed).and(drawn).and(laid).and(written)
    })
}
