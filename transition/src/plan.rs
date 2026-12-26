// The plan of the transition: which pieces there are, when each of them is seen, when it goes.
use crate::hud::Src;
use crate::io::{FPS, Frame, Replay, Side};
use crate::sched::{self, Move, Seen, Sight};
use crate::seg::{self, Kind, Seg};
use crate::sound::Hit;
use rayon::prelude::*;
use std::collections::HashMap;

/// seconds one piece takes, from the arrows to the snap
const PIECE: f32 = 0.62;

/// a short transition has quicker pieces; `len` in frames at the usual rate
fn duration(len: f32) -> f32 {
    (0.48 + (len - 80.0) * 0.00875).clamp(0.42, PIECE)
}

pub struct Plan {
    pub seg: Seg,
    pub moves: Vec<Move>,
    /// duration of a piece compared with the normal one
    pub scale: f32,
    /// when the last piece goes
    pub late: f32,
    /// frames around the kills: nothing moves near the crosshair
    pub quiet: Vec<(f32, f32)>,
}

/// what one frame says about the pieces: where they are, and their share of the area around the crosshair
type Look = (Vec<Option<Sight>>, Vec<f32>);

impl Plan {
    /// `up`: from the ground to the sky; `go` fails when the work has to stop
    pub fn new(
        sides: [&Side; 2],
        src: &[Src; 2],
        rep: &Replay,
        (start, len): (usize, usize),
        up: bool,
        go: &(dyn Fn() -> Result<(), String> + Sync),
    ) -> Result<Plan, String> {
        let fps = sides[0].clock.fps;
        // frames for one at the usual rate
        let (one, every) = (fps / FPS, (fps / FPS) as usize);
        let (total, end, dur) = (len as f32 / fps, start + len, duration(len as f32 / one));
        let near = |k: &f32| *k > start as f32 + 12.0 * one && *k < end as f32;
        let quiet: Vec<(f32, f32)> = rep.kills.iter().map(|k| k.0).filter(near).map(|k| (k - 5.0 * one, k + 8.0 * one)).collect();
        let sec = |k: f32| (k - start as f32) / fps;
        let quiet_t: Vec<(f32, f32)> = quiet.iter().map(|q| (sec(q.0), sec(q.1))).collect();

        // the pieces come out of 13 frames of the first side and every second of them of the other side
        let keys: Vec<(usize, usize)> = (0..=12)
            .map(|i| start + i * len / 12)
            .flat_map(|k| [(k, 0), (k, 1)])
            .filter(|(k, s)| *s == 0 || (k - start) * 12 / len % 2 == 0)
            .collect();
        let load = |(k, s): &(usize, usize)| go().and_then(|_| Ok((*k, sides[*s].load_small(*k)?)));
        let frames: Vec<(usize, Frame)> = keys.par_iter().map(load).collect::<Result<_, _>>()?;
        // looking through a scope only its opening counts
        let look = |k: usize| keys.iter().any(|q| q.0 == k) || (k - start) % (2 * every) == 0;
        let (w, h) = (sides[0].w, sides[0].h);
        let open: HashMap<usize, Option<f32>> = (start..=end)
            .into_par_iter()
            .filter(|k| look(*k))
            .map(|k| go().and_then(|_| Ok((k, src[0].scope(k, w, h)?))))
            .collect::<Result<_, _>>()?;
        let cam = |k: usize| sides[0].cam(k);
        let cuts: Vec<f32> = (start + 1..=end).filter(|k| cam(k - 1).cut(cam(*k))).map(|k| sec(k as f32 - 0.5)).collect();
        let scopes: Vec<Option<f32>> = keys.iter().map(|q| open[&q.0]).collect();
        let seg = Seg::build(&frames, &scopes, rep);
        drop(frames);
        go()?;

        let step = every * if cuts.is_empty() { 4 } else { 2 };
        let looks: Vec<Look> = (0..=len / step)
            .into_par_iter()
            .map(|i| {
                go()?;
                let k = start + i * step;
                let f = sides[0].load_small(k)?;
                let calm = quiet.iter().any(|q| k as f32 >= q.0 - 2.0 * one && k as f32 <= q.1 + 2.0 * one);
                Ok(watch(&seg, &seg.label(k, &f, rep), &f, sec(k as f32), open[&k], calm))
            })
            .collect::<Result<_, String>>()?;
        let np = seg.pieces.len();
        let seen: Vec<Seen> =
            (0..np).map(|p| Seen { cuts: cuts.clone(), s: looks.iter().filter_map(|s| s.0[p]).collect() }).collect();
        let most = |p: usize| looks.iter().map(|s| s.1[p]).fold(0.0, f32::max);
        let cross: Vec<f32> = (0..np).map(most).map(|c| if c > 0.035 { c } else { 0.0 }).collect();
        let moves = sched::plan(&seg, &seen, total, dur, &quiet_t, &cross, cam(start), up);
        Ok(Plan { seg, moves, scale: dur / PIECE, late: sched::late(total, dur), quiet })
    }

    /// what is heard of the pieces
    pub fn hits(&self) -> Vec<Hit> {
        let hit = |m: &Move| Hit {
            start: m.start as f64,
            pull: (m.start + sched::TUG * self.scale) as f64,
            land: (m.start + sched::LAND * self.scale) as f64,
            area: m.area as f64,
            x: m.sx as f64,
            weapon: m.kind == Kind::Weapon,
        };
        self.moves.iter().filter(|m| m.shown).map(hit).collect()
    }
}

/// `open` = radius of the scope, `calm` = the area around the crosshair is asked for
fn watch(seg: &Seg, lab: &[u16], f: &Frame, t: f32, open: Option<f32>, calm: bool) -> Look {
    #[derive(Clone, Copy, Default)]
    struct Sum {
        n: u32,
        x: f32,
        y: f32,
        /// pixels around the crosshair
        mid: u32,
    }
    let np = seg.pieces.len();
    let unit = f.h as f32 / 720.0;
    let (cx, cy, r) = (f.w as f32 * 0.5, f.h as f32 * 0.5, f.h as f32 * 0.18);
    let inside = |i: &usize| !open.is_some_and(|r| seg::outside(r, i % f.w, i / f.w, f));
    let part = open.map_or(1.0, |r| seg::share(r, f));
    let mut sum = vec![Sum::default(); np];
    let mut mid = 0;
    for i in (0..lab.len()).filter(inside) {
        let (x, y) = ((i % f.w) as f32, (i / f.w) as f32);
        let q = &mut sum[lab[i] as usize];
        q.n += 1;
        q.x += x;
        q.y += y;
        if (x - cx) * (x - cx) + (y - cy) * (y - cy) < r * r {
            q.mid += 1;
            mid += 1
        }
    }
    // centre: the pixel of the piece closest to its middle, so that the arrows stand on the piece
    let middle: Vec<(f32, f32)> = sum.iter().map(|q| (q.x / q.n.max(1) as f32, q.y / q.n.max(1) as f32)).collect();
    let mut best = vec![(f32::MAX, 0usize); np];
    for i in (0..lab.len()).filter(inside) {
        let l = lab[i] as usize;
        let (dx, dy) = ((i % f.w) as f32 - middle[l].0, (i / f.w) as f32 - middle[l].1);
        let d = dx * dx + dy * dy;
        if d < best[l].0 {
            best[l] = (d, i)
        }
    }
    let sight = |p: usize| {
        let i = best[p].1;
        (sum[p].n as f32 > 40.0 * unit * unit).then(|| Sight {
            t,
            area: sum[p].n as f32 / (lab.len() as f32 * part),
            center: f.pos(i),
            x: (i % f.w) as f32 / f.w as f32,
            y: (i / f.w) as f32 / f.h as f32,
        })
    };
    let cross = sum.iter().map(|q| if calm { q.mid as f32 / mid as f32 } else { 0.0 }).collect();
    ((0..np).map(sight).collect(), cross)
}

#[cfg(test)]
mod tests {
    #[test]
    fn duration() {
        assert_eq!(super::duration(96.0), 0.62);
        assert_eq!(super::duration(144.0), 0.62);
        assert_eq!(super::duration(80.0), 0.48);
        assert_eq!(super::duration(60.0), 0.42);
    }
}
