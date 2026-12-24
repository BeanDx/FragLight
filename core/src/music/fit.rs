//! Which second of the track the video starts on and how its speed changes a little between the kills, so
//! that the heaviest kill lands on the drop and the others on beats.
//!
//! One kill is pinned to one place of the track (a drop, or a bar start as the second choice) and the rest is
//! found outwards from it with dynamic programming: every kill may land a bit earlier or later than it naturally
//! does, that costs distortion in the gap before it, and landing off the beats costs too. The cheapest pin wins.
//! The part before the first kill needs no speed change: the start of the track moves instead.
use super::analysis::Analysis;

/// A kill in the finished video
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kill {
    /// second of the video
    pub at: f64,
    /// the heaviest one goes on the drop
    pub weight: f32,
}

/// The finished video as the clip settings make it, before any fitting
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Timeline {
    pub secs: f64,
    /// by time
    pub kills: Vec<Kill>,
    /// cuts between clips: speed may change there freely
    pub cuts: Vec<f64>,
    /// slow-mo parts, where a bigger speed change goes unnoticed
    pub slow: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    /// second of the video before and after the speed changes
    pub was: f64,
    pub at: f64,
    /// second of the track the kill lands on is offset + at; this is the nearest beat there
    pub beat: f64,
    /// how far off the kill is, seconds: offset + at - beat
    pub off: f64,
    /// what `beat` is: 1 a beat, 2 the middle between two beats, 4 a quarter of the way, 0 the track has no beats
    pub div: u8,
    pub drop: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Fit {
    /// second of the track at the start of the video, below zero when the music starts later than the video
    pub offset: f64,
    /// parts of the original video and their speed, in a row from 0 to its end
    pub speed: Vec<(f64, f64, f64)>,
    /// length of the video after the speed changes
    pub secs: f64,
    pub kills: Vec<Placed>,
}

/// Beats less sure than this are not worth bending the video for
const SURE: f32 = 0.25;
/// Speed doesn't change this close to a kill
const CALM: f64 = 0.12;
/// Kills closer than this are one moment
const SAME: f64 = 0.1;
/// Gaps with less free time than this keep their natural length
const ROOM: f64 = 0.1;
/// How much longer a second of the video may get, minus one: speed 1.12..0.90, and 1.25..0.80 in slow-mo
const FAST: f64 = 1.0 / 1.12 - 1.0;
const LAZY: f64 = 1.0 / 0.90 - 1.0;
const SLOW_FAST: f64 = 1.0 / 1.25 - 1.0;
const SLOW_LAZY: f64 = 1.0 / 0.80 - 1.0;
/// The way to the first kill may only be hurried a little, it is long and usually calm
const LEAD_FAST: f64 = 1.0 / 1.06 - 1.0;
/// Slow-mo takes this many times more of a change than normal speed
const HIDDEN: f64 = 4.0;
/// Price of distortion: 10% for a second is 0.1, a kill between two beats is about 0.55
const BEND: f64 = 10.0;
/// Off the beat by this costs 1
const MISS: f64 = 0.04;
/// Landing nowhere near a beat
const NOWHERE: f64 = 2.5;
/// Step of the landing price table and of the search, seconds
const FINE: f64 = 0.004;
/// The first look at every pin is this many times coarser
const COARSE: i64 = 3;
/// Music may start this much later than the video if that puts a kill on the drop
const WAIT: f64 = 2.0;

#[derive(Clone, Copy)]
struct Beat {
    at: f64,
    strength: f64,
    bar: bool,
}

/// The beats, and what landing on any moment of the track costs
struct Grid {
    beats: Vec<Beat>,
    /// usual time between beats
    period: f64,
    drops: Vec<f64>,
    table: Vec<f32>,
}

impl Grid {
    fn new(a: &Analysis) -> Grid {
        let mut beats: Vec<Beat> = Vec::with_capacity(a.beats.len());
        let mut bars = vec![false; a.beats.len()];
        for &b in &a.bars {
            if let Some(x) = bars.get_mut(b) {
                *x = true;
            }
        }
        for (i, &at) in a.beats.iter().enumerate() {
            if at.is_finite() && at >= 0.0 && beats.last().is_none_or(|b| at - b.at > 0.05) {
                let s = a.strength.get(i).copied().filter(|s| s.is_finite()).unwrap_or(0.5);
                beats.push(Beat { at, strength: s.clamp(0.0, 1.0) as f64, bar: bars[i] });
            }
        }
        let mut d: Vec<f64> = beats.windows(2).map(|w| w[1].at - w[0].at).collect();
        d.sort_by(f64::total_cmp);
        let period = d.get(d.len() / 2).copied().unwrap_or(0.5);
        let drops = a.drops.iter().copied().filter(|d| d.is_finite() && *d >= 0.0).collect();
        Grid { beats, period, drops, table: Vec::new() }
    }

    /// The best thing to land on around p when the next beat is number i: price, its time, what part of a beat
    fn land_at(&self, i: usize, p: f64) -> Option<(f64, f64, u8)> {
        let mut best: Option<(f64, f64, u8)> = None;
        let mut take = |base: f64, at: f64, div: u8| {
            let c = (base + ((p - at) / MISS).powi(2)).min(NOWHERE);
            let near = best.is_none_or(|b| c < b.0 || c == b.0 && (p - at).abs() < (p - b.1).abs());
            if near {
                best = Some((c, at, div));
            }
        };
        let beat = |b: &Beat| 0.25 * (1.0 - b.strength) + if b.bar { 0.0 } else { 0.1 };
        let prev = i.checked_sub(1).and_then(|i| self.beats.get(i));
        let next = self.beats.get(i);
        for b in prev.into_iter().chain(next) {
            take(beat(b), b.at, 1);
        }
        if let (Some(x), Some(y)) = (prev, next) {
            let l = y.at - x.at;
            // a hole in the beats (a break without drums) has nothing to divide
            if l < self.period * 1.8 {
                // the shorter the step, the less it is felt as rhythm
                let part = |l: f64| (0.13 / l).clamp(0.25, 1.6);
                take(part(l / 2.0), x.at + l / 2.0, 2);
                take(part(l / 4.0), x.at + l / 4.0, 4);
                take(part(l / 4.0), x.at + l * 0.75, 4);
            }
        }
        best
    }

    fn land(&self, p: f64) -> Option<(f64, f64, u8)> {
        self.land_at(self.beats.partition_point(|b| b.at <= p), p)
    }

    fn fill(&mut self) {
        let end = self.beats.last().map_or(0.0, |b| b.at) + 0.5;
        let n = (end.min(7200.0) / FINE) as usize;
        let mut i = 0;
        self.table = (0..n)
            .map(|k| {
                let p = k as f64 * FINE;
                while self.beats.get(i).is_some_and(|b| b.at <= p) {
                    i += 1;
                }
                self.land_at(i, p).map_or(NOWHERE, |l| l.0) as f32
            })
            .collect();
    }

    /// Price of a landing by the index in the table; no music there is as bad as no beat
    fn price(&self, k: i64) -> f32 {
        usize::try_from(k).ok().and_then(|k| self.table.get(k)).copied().unwrap_or(NOWHERE as f32)
    }
}

/// Kills at the same time, as one
#[derive(Clone, Copy)]
struct Moment {
    at: f64,
    /// 0.25..1, next to the heaviest one
    weight: f64,
    /// time around it that keeps its speed
    from: f64,
    to: f64,
}

/// Time between two moments
#[derive(Default)]
struct Gap {
    /// parts whose speed may change: from, to, slow-mo
    parts: Vec<(f64, f64, bool)>,
    normal: f64,
    slow: f64,
}

impl Gap {
    fn new(from: f64, to: f64, slow: &[(f64, f64)]) -> Gap {
        let mut g = Gap::default();
        if to - from < ROOM {
            return g;
        }
        let mut x = from;
        for &(a, b) in slow {
            let (a, b) = (a.max(x), b.min(to));
            if b > a {
                if a > x {
                    g.parts.push((x, a, false));
                }
                g.parts.push((a, b, true));
                x = b;
            }
        }
        if x < to {
            g.parts.push((x, to, false));
        }
        for p in &g.parts {
            *(if p.2 { &mut g.slow } else { &mut g.normal }) += p.1 - p.0;
        }
        g
    }

    /// The most the gap can shrink (below zero) and grow, seconds
    fn reach(&self) -> (f64, f64) {
        (self.normal * FAST + self.slow * SLOW_FAST, self.normal * LAZY + self.slow * SLOW_LAZY)
    }

    /// How much longer a second gets at normal speed and in slow-mo for the gap to grow by d
    fn bend(&self, d: f64) -> (f64, f64) {
        if self.normal + self.slow <= 0.0 {
            return (0.0, 0.0);
        }
        let s = (d / (self.normal + HIDDEN * self.slow) * HIDDEN).clamp(SLOW_FAST, SLOW_LAZY);
        let n = if self.normal > 1e-9 { (d - self.slow * s) / self.normal } else { 0.0 };
        (n.clamp(FAST, LAZY), s)
    }

    fn price(&self, d: f64) -> f64 {
        let (n, s) = self.bend(d);
        BEND * (self.normal * n * n + self.slow * s * s / HIDDEN)
    }
}

/// Prices of every change of a gap in steps of the search, from the shortest: (first step, prices)
type Steps = (i64, Vec<f32>);

/// The video ready for the search
struct Video {
    secs: f64,
    moments: Vec<Moment>,
    gaps: Vec<Gap>,
    /// free time before the first kill
    lead: f64,
}

impl Video {
    fn new(t: &Timeline, secs: f64, kills: &[Kill]) -> Video {
        let top = kills.iter().map(|k| k.weight).fold(0.0f32, f32::max);
        let part = |k: &Kill| if top > 0.0 { (k.weight / top).clamp(0.25, 1.0) as f64 } else { 1.0 };
        let mut moments: Vec<Moment> = Vec::new();
        for k in kills {
            match moments.last_mut() {
                // `from` holds the first kill of the moment here, `to` the last one
                Some(m) if k.at - m.from < SAME => {
                    m.to = k.at;
                    if part(k) > m.weight {
                        (m.at, m.weight) = (k.at, part(k));
                    }
                }
                _ => moments.push(Moment { at: k.at, weight: part(k), from: k.at, to: k.at }),
            }
        }
        // a jump of speed at a cut isn't seen, so the calm time ends there
        for m in &mut moments {
            let cut = |x: &&f64| x.is_finite();
            let before = t.cuts.iter().filter(cut).copied().filter(|c| *c <= m.from).fold(0.0, f64::max);
            let after = t.cuts.iter().filter(cut).copied().filter(|c| *c > m.to).fold(secs, f64::min);
            m.from = (m.from - CALM).max(before);
            m.to = (m.to + CALM).min(after);
        }
        let mut slow: Vec<(f64, f64)> = t.slow.iter().copied().filter(|s| s.0.is_finite() && s.1.is_finite() && s.1 > s.0).collect();
        slow.sort_by(|a, b| a.0.total_cmp(&b.0));
        let gaps = moments.windows(2).map(|w| Gap::new(w[0].to, w[1].from, &slow)).collect();
        let lead = moments.first().map_or(0.0, |m| if m.from < ROOM { 0.0 } else { m.from });
        Video { secs, moments, gaps, lead }
    }

    fn steps(&self, step: f64) -> Vec<Steps> {
        self.gaps
            .iter()
            .map(|g| {
                let (lo, hi) = g.reach();
                let (lo, hi) = ((lo / step).ceil() as i64, (hi / step).floor() as i64);
                (lo, (lo..=hi).map(|k| g.price(k as f64 * step) as f32).collect())
            })
            .collect()
    }
}

/// One way to pin the video to the track
#[derive(Clone, Copy)]
struct Pin {
    moment: usize,
    /// second of the track
    to: f64,
    price: f64,
}

/// How far a kill may drift from where the pin alone puts it, in steps, and how big a step is
struct Search {
    span: i64,
    mul: i64,
    steps: Vec<Steps>,
}

impl Search {
    fn new(v: &Video, drift: f64, mul: i64) -> Search {
        Search { span: (drift / (FINE * mul as f64)).ceil() as i64, mul, steps: v.steps(FINE * mul as f64) }
    }

    /// Drifts of the moments on one side of the pin, nearest first, and their price. `first` limits the drift
    /// of the very first kill, as that moves the start of the track.
    fn side(&self, g: &Grid, v: &Video, pin: &Pin, right: bool, first: (f64, f64)) -> (f64, Vec<i64>) {
        let n = (2 * self.span + 1) as usize;
        let idx: Vec<usize> = if right { (pin.moment + 1..v.moments.len()).collect() } else { (0..pin.moment).rev().collect() };
        let mut rows: Vec<Vec<f32>> = Vec::with_capacity(idx.len() + 1);
        let mut start = vec![f32::INFINITY; n];
        start[self.span as usize] = 0.0;
        rows.push(start);
        // to the left a gap that grows by k puts the earlier kill k steps earlier
        let gap = |i: usize| if right { &self.steps[i - 1] } else { &self.steps[i] };
        let sign = if right { 1 } else { -1 };
        for &i in &idx {
            let prev = &rows[rows.len() - 1];
            let mut row = vec![f32::INFINITY; n];
            let (lo, prices) = gap(i);
            for (j, &c) in prices.iter().enumerate() {
                let d = (lo + j as i64) * sign;
                let k = d.unsigned_abs() as usize;
                if k >= n {
                    continue;
                }
                let (to, from) = if d >= 0 { (&mut row[k..], &prev[..n - k]) } else { (&mut row[..n - k], &prev[k..]) };
                for (t, f) in to.iter_mut().zip(from) {
                    *t = t.min(f + c);
                }
            }
            let m = &v.moments[i];
            let base = ((pin.to + m.at - v.moments[pin.moment].at) / FINE).round() as i64;
            for (k, x) in row.iter_mut().enumerate() {
                let d = (k as i64 - self.span) * self.mul;
                let s = d as f64 * FINE;
                if i == 0 && (s < first.0 || s > first.1) {
                    *x = f32::INFINITY;
                } else {
                    *x += m.weight as f32 * g.price(base + d);
                }
            }
            rows.push(row);
        }
        // the way back from the cheapest end
        let least = |r: &[f32]| r.iter().enumerate().min_by(|a, b| a.1.total_cmp(b.1)).map_or((0, 0.0), |x| (x.0, *x.1));
        let (mut at, price) = least(&rows[rows.len() - 1]);
        if !price.is_finite() {
            return (f64::INFINITY, vec![0; idx.len()]);
        }
        let mut out = vec![0; idx.len()];
        for (r, &i) in idx.iter().enumerate().rev() {
            out[r] = at as i64 - self.span;
            let (lo, prices) = gap(i);
            let mut best = (f32::INFINITY, at);
            for (j, &c) in prices.iter().enumerate() {
                let from = at as i64 - (lo + j as i64) * sign;
                if let Some(f) = usize::try_from(from).ok().and_then(|f| rows[r].get(f))
                    && f + c < best.0
                {
                    best = (f + c, from as usize);
                }
            }
            at = best.1;
        }
        (price as f64, out)
    }

    /// Price for an average kill and the drift of every moment in seconds
    fn run(&self, g: &Grid, v: &Video, pin: &Pin, first: (f64, f64)) -> (f64, Vec<f64>) {
        let (l, left) = self.side(g, v, pin, false, first);
        let (r, right) = self.side(g, v, pin, true, first);
        let own = v.moments[pin.moment].weight * g.price((pin.to / FINE).round() as i64) as f64;
        let all: f64 = v.moments.iter().map(|m| m.weight).sum();
        let s = FINE * self.mul as f64;
        let d = left.iter().rev().chain(&[0]).chain(&right).map(|k| *k as f64 * s).collect();
        ((l + r + own) / all.max(1e-9), d)
    }
}

/// Loudness of the section at a second of the track, 0..1
fn energy(a: &Analysis, p: f64) -> f64 {
    a.sections.iter().find(|s| p >= s.from && p < s.to).map_or(0.5, |s| if s.energy.is_finite() { s.energy.clamp(0.0, 1.0) as f64 } else { 0.5 })
}

/// The beats are worth following
fn sure(a: &Analysis, g: &Grid) -> bool {
    a.confidence >= SURE && g.beats.len() >= 2
}

fn length(a: &Analysis) -> f64 {
    if a.secs.is_finite() && a.secs > 0.0 { a.secs } else { f64::INFINITY }
}

/// What starting on this second of the track costs by itself: silence at the start or at the end, quiet kills
fn start_price(a: &Analysis, v: &Video, offset: f64) -> f64 {
    let mut c = 0.0;
    // hurrying to the first kill hides some of the silence
    let wait = -offset + v.lead * LEAD_FAST;
    if wait > WAIT {
        c += 4.0 + 0.3 * wait;
    } else if wait > 0.0 {
        c += 0.4 * wait;
    }
    let len = length(a);
    if len < v.secs {
        // the end is silent anyway: every second skipped at the start makes it longer
        c += 0.1 * offset.max(0.0);
    } else {
        let none = offset + v.secs - len;
        if none > 0.5 {
            c += 3.0 + 0.3 * none;
        }
    }
    let quiet: f64 = v.moments.iter().map(|m| 1.0 - energy(a, offset + m.at)).sum();
    c + 0.2 * quiet / v.moments.len().max(1) as f64
}

/// Everything worth trying. A drop under the heaviest kill is the aim; a lesser kill on it comes next, that
/// still sounds planned; then the heaviest kill on a bar start, better in a loud part.
fn pins(a: &Analysis, g: &Grid, v: &Video, flat: bool) -> Vec<Pin> {
    let mut out = Vec::new();
    for (i, m) in v.moments.iter().enumerate() {
        let lesser = if m.weight > 0.98 { 0.0 } else { 1.1 + 0.7 * (1.0 - m.weight) };
        for (r, &d) in g.drops.iter().enumerate() {
            out.push(Pin { moment: i, to: d, price: lesser + (0.15 * r as f64).min(0.6) });
        }
    }
    // the last of equally heavy kills is the climax
    let Some(top) = v.moments.iter().rposition(|m| m.weight > 0.98) else { return out };
    let opens = |p: f64| a.sections.iter().any(|s| s.loud && (s.from - p).abs() < 0.15);
    if flat {
        for s in a.sections.iter().filter(|s| s.from.is_finite()) {
            let loud = if s.loud { 0.0 } else { 0.6 };
            out.push(Pin { moment: top, to: s.from, price: 2.0 + loud + 0.5 * (1.0 - energy(a, s.from)) });
        }
    } else {
        let any = g.beats.iter().any(|b| b.bar);
        for b in g.beats.iter().filter(|b| b.bar || !any) {
            let open = if opens(b.at) { -0.3 } else { 0.0 };
            out.push(Pin { moment: top, to: b.at, price: 2.0 + open + 0.5 * (1.0 - b.strength) + 0.5 * (1.0 - energy(a, b.at)) });
        }
    }
    // from the very start of the track, when nothing else is possible
    out.push(Pin { moment: top, to: v.moments[top].at, price: 3.0 });
    out
}

/// Kills cleaned up: finite, inside the video, by time
fn clean(t: &Timeline) -> (f64, Vec<Kill>) {
    let secs = if t.secs.is_finite() { t.secs.max(0.0) } else { 0.0 };
    let mut k: Vec<Kill> = t
        .kills
        .iter()
        .filter(|k| k.at.is_finite())
        .map(|k| Kill { at: k.at.clamp(0.0, secs), weight: if k.weight.is_finite() { k.weight.max(0.0) } else { 0.0 } })
        .collect();
    k.sort_by(|a, b| a.at.total_cmp(&b.at));
    (secs, k)
}

/// Speed parts and the start for the moments moved by `drift`; from the pin outwards, so that it stays exact
fn build(a: &Analysis, g: &Grid, v: &Video, kills: &[Kill], pin: &Pin, drift: &[f64], hurry: bool) -> Fit {
    let n = v.moments.len();
    let natural = |i: usize| pin.to + v.moments[i].at - v.moments[pin.moment].at;
    // the search works in steps: what landed within one goes exactly on the beat, if the gap allows
    let want = |i: usize| {
        let p = natural(i) + drift[i];
        g.land(p).filter(|l| (l.1 - p).abs() <= FINE * 1.5).map_or(p, |l| l.1)
    };
    let mut grow = vec![0.0; v.gaps.len()];
    let mut at = vec![pin.to; n];
    for i in pin.moment + 1..n {
        let len = v.moments[i].at - v.moments[i - 1].at;
        let (lo, hi) = v.gaps[i - 1].reach();
        grow[i - 1] = (want(i) - at[i - 1] - len).clamp(lo, hi);
        at[i] = at[i - 1] + len + grow[i - 1];
    }
    for i in (0..pin.moment).rev() {
        let len = v.moments[i + 1].at - v.moments[i].at;
        let (lo, hi) = v.gaps[i].reach();
        grow[i] = (at[i + 1] - want(i) - len).clamp(lo, hi);
        at[i] = at[i + 1] - len - grow[i];
    }
    let mut offset = at[0] - v.moments[0].at;
    let mut speed: Vec<(f64, f64, f64)> = Vec::new();
    let mut push = |from: f64, to: f64, longer: f64| {
        let f = 1.0 / (1.0 + longer);
        match speed.last_mut() {
            _ if to - from <= 1e-9 => {}
            Some(l) if (l.2 - f).abs() < 1e-6 => l.1 = to,
            _ => speed.push((from, to, f)),
        }
    };
    let mut x = 0.0;
    if hurry && offset < 0.0 && v.lead > 0.0 {
        let r = (offset / v.lead).max(LEAD_FAST);
        push(0.0, v.lead, r);
        x = v.lead;
        offset -= r * v.lead;
        // rounding only
        if offset.abs() < 1e-9 {
            offset = 0.0;
        }
    }
    for (gap, d) in v.gaps.iter().zip(&grow) {
        let (n, s) = gap.bend(*d);
        for p in &gap.parts {
            push(x, p.0, 0.0);
            push(p.0, p.1, if p.2 { s } else { n });
            x = p.1;
        }
    }
    push(x, v.secs, 0.0);
    finish(a, g, v.secs, kills, offset, speed)
}

/// Where everything really ended up
fn finish(a: &Analysis, g: &Grid, secs: f64, kills: &[Kill], offset: f64, speed: Vec<(f64, f64, f64)>) -> Fit {
    let placed = kills
        .iter()
        .map(|k| {
            let at = map(&speed, k.at);
            let p = offset + at;
            let drop = a.drops.iter().copied().find(|d| (d - p).abs() < 0.03);
            let (beat, div) = match (drop, g.land(p)) {
                (Some(d), _) => (d, 1),
                (_, Some(l)) => (l.1, l.2),
                _ => (p, 0),
            };
            Placed { was: k.at, at, beat, off: p - beat, div, drop: drop.is_some() }
        })
        .collect();
    Fit { offset, secs: map(&speed, secs), speed, kills: placed }
}

fn plain(secs: f64) -> Vec<(f64, f64, f64)> {
    if secs > 0.0 { vec![(0.0, secs, 1.0)] } else { Vec::new() }
}

/// A video without kills: the drop about a third of the way in, without a drop the loudest part
fn best_part(a: &Analysis, g: &Grid, secs: f64) -> f64 {
    let last = (length(a) - secs).max(0.0);
    let mut best = (f64::INFINITY, 0.0);
    let mut take = |want: f64, price: f64| {
        let o = want.clamp(0.0, last);
        let c = price + 3.0 * (o - want).abs() / secs.max(1.0);
        if c < best.0 {
            best = (c, o);
        }
    };
    for (r, d) in g.drops.iter().enumerate() {
        take(d - secs / 3.0, 0.15 * r as f64);
    }
    for s in a.sections.iter().filter(|s| s.loud && s.from.is_finite()) {
        take(s.from - secs / 3.0, 2.0 - energy(a, s.from));
    }
    if best.0.is_infinite() {
        // dB every 0.1 s: the window with the most power
        let n = ((secs * 10.0) as usize).clamp(1, a.curve.len().max(1));
        let pow: Vec<f64> = a.curve.iter().map(|d| if d.is_finite() { 10f64.powf(*d as f64 / 10.0) } else { 0.0 }).collect();
        let mut sum: f64 = pow.iter().take(n).sum();
        let mut top = (sum, 0);
        for i in n..pow.len() {
            sum += pow[i] - pow[i - n];
            if sum > top.0 * 1.0001 {
                top = (sum, i + 1 - n);
            }
        }
        return (top.1 as f64 / 10.0).min(last);
    }
    best.1
}

pub fn fit(a: &Analysis, t: &Timeline) -> Fit {
    let (secs, kills) = clean(t);
    let mut g = Grid::new(a);
    if secs <= 0.0 {
        return Fit::default();
    }
    if kills.is_empty() {
        let o = best_part(a, &g, secs);
        return finish(a, &g, secs, &kills, o, plain(secs));
    }
    let v = Video::new(t, secs, &kills);
    let flat = !sure(a, &g);
    let base = |p: &Pin| p.to - v.moments[p.moment].at;
    let mut all = pins(a, &g, &v, flat);
    for p in &mut all {
        p.price += start_price(a, &v, base(p));
    }
    if flat {
        let Some(p) = all.iter().min_by(|a, b| a.price.total_cmp(&b.price)) else { return Fit::default() };
        return build(a, &g, &v, &kills, p, &vec![0.0; v.moments.len()], true);
    }
    g.fill();
    // most promising first: how the kills land with no speed changes says a bit about how they can
    let sum: f64 = v.moments.iter().map(|m| m.weight).sum();
    let mut order: Vec<(f64, Pin)> = all
        .iter()
        .map(|p| {
            let c: f64 = v.moments.iter().map(|m| m.weight * g.price(((base(p) + m.at) / FINE).round() as i64) as f64).sum();
            (p.price + 0.3 * c / sum, *p)
        })
        .collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    // the start of the track may not slide below zero
    let first = |p: &Pin| (-base(p).max(0.0), f64::INFINITY);
    let quick = Search::new(&v, 0.6, COARSE);
    let mut found: Vec<(f64, Pin)> = Vec::new();
    let mut best = f64::INFINITY;
    for (_, p) in order.iter().take(48) {
        if p.price < best {
            let c = p.price + quick.run(&g, &v, p, first(p)).0;
            best = best.min(c);
            found.push((c, *p));
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let fine = Search::new(&v, 0.9, 1);
    let best = found
        .iter()
        .take(2)
        .map(|(_, p)| {
            let (c, d) = fine.run(&g, &v, p, first(p));
            (p.price + c, p, d)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    match best {
        Some((_, p, d)) => build(a, &g, &v, &kills, p, &d, true),
        None => finish(a, &g, secs, &kills, 0.0, plain(secs)),
    }
}

/// The track was moved by hand: the start stays within about half a beat of `offset`, and the speed changes
/// are found again for it. Without beats to hold on to the start is taken as it is.
pub fn fit_at(a: &Analysis, t: &Timeline, offset: f64) -> Fit {
    if !offset.is_finite() {
        return fit(a, t);
    }
    let (secs, kills) = clean(t);
    if secs <= 0.0 {
        return Fit::default();
    }
    let len = length(a);
    let offset = offset.clamp(-secs, if len.is_finite() { len } else { f64::MAX });
    let mut g = Grid::new(a);
    if kills.is_empty() || !sure(a, &g) {
        return finish(a, &g, secs, &kills, offset, plain(secs));
    }
    g.fill();
    let v = Video::new(t, secs, &kills);
    let near = (g.period * 0.55).clamp(0.2, 0.5);
    // the heaviest kill on every beat and half beat around, or right where it is
    let top = v.moments.iter().rposition(|m| m.weight > 0.98).unwrap_or(0);
    let p = offset + v.moments[top].at;
    let mut all = vec![Pin { moment: top, to: p, price: 0.0 }];
    for (i, b) in g.beats.iter().enumerate() {
        let half = g.beats.get(i + 1).map(|n| (b.at + n.at) / 2.0);
        for to in std::iter::once(b.at).chain(half).filter(|x| (x - p).abs() <= near) {
            let drop = if g.drops.iter().any(|d| (d - to).abs() < 0.03) { -0.5 } else { 0.0 };
            all.push(Pin { moment: top, to, price: drop + (to - p).abs() });
        }
    }
    let fine = Search::new(&v, 0.9, 1);
    let best = all
        .iter()
        .map(|x| {
            let moved = x.to - p;
            let low = if offset >= 0.0 { (-near - moved).max((-(offset + moved)).min(0.0)) } else { -near - moved };
            let (c, d) = fine.run(&g, &v, x, (low, near - moved));
            (x.price + c, x, d)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    match best {
        Some((_, x, d)) => build(a, &g, &v, &kills, x, &d, offset >= 0.0),
        None => finish(a, &g, secs, &kills, offset, plain(secs)),
    }
}

/// Second of the original video -> second after the speed changes. Past the end the last speed goes on.
pub fn map(speed: &[(f64, f64, f64)], t: f64) -> f64 {
    let mut out = 0.0;
    for (i, &(from, to, f)) in speed.iter().enumerate() {
        if t <= from {
            break;
        }
        let end = if i + 1 == speed.len() { t } else { t.min(to) };
        out += (end - from) / f;
    }
    if speed.is_empty() || t < 0.0 { t } else { out }
}

/// Puts the speed changes into the clip's own segments (recording start, end or None for till the end, speed),
/// in the order they play: they are split where the speed changes and both speeds are multiplied.
/// A segment without an end never stops for this function, so the last speed goes on in it, and anything after
/// it can't be placed in time and is left as it is.
pub fn compose(segs: &[(f64, Option<f64>, f64)], speed: &[(f64, f64, f64)]) -> Vec<(f64, Option<f64>, f64)> {
    let mut out = Vec::with_capacity(segs.len() + speed.len());
    // second of the original video, and the speed part it is in
    let (mut x, mut k) = (0.0, 0);
    for (i, &(start, end, own)) in segs.iter().enumerate() {
        if own.is_nan() || own <= 0.0 || speed.is_empty() {
            out.push((start, end, own));
            continue;
        }
        let stop = end.map_or(f64::INFINITY, |e| x + (e - start).max(0.0) / own);
        let from = x;
        while x < stop {
            while k + 1 < speed.len() && speed[k].1 <= x + 1e-6 {
                k += 1;
            }
            let last = k + 1 == speed.len();
            // what's left after a split and shorter than a microsecond is rounding
            let to = if last || speed[k].1 > stop - 1e-6 { stop } else { speed[k].1 };
            let e = if to == stop { end } else { Some(start + (to - from) * own) };
            out.push((start + (x - from) * own, e, own * speed[k].2));
            x = to;
        }
        if end.is_none() {
            out.extend_from_slice(&segs[i + 1..]);
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::analysis::Section;
    use super::*;

    struct Lcg(u64);

    impl Lcg {
        /// 0..1
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as f64 / (1u64 << 31) as f64
        }
    }

    /// A track with a beat every period(t) seconds, bars of four, a quiet start and loud parts from the drops on
    fn track(secs: f64, period: impl Fn(f64) -> f64, drops: &[f64]) -> Analysis {
        let mut a = Analysis { secs, confidence: 0.9, loudness: -9.0, ..Default::default() };
        let mut t = 0.31;
        while t < secs {
            let bar = a.beats.len().is_multiple_of(4);
            if bar {
                a.bars.push(a.beats.len());
            }
            a.beats.push(t);
            a.strength.push(if bar { 0.9 } else { 0.6 });
            t += period(t);
        }
        // drops go on the nearest bar
        a.drops = drops.iter().map(|d| a.bars.iter().map(|b| a.beats[*b]).min_by(|x, y| (x - d).abs().total_cmp(&(y - d).abs())).unwrap()).collect();
        a.bpm = 60.0 / period(0.0);
        let mut by = a.drops.clone();
        by.sort_by(f64::total_cmp);
        let mut x = 0.0;
        for d in by {
            a.sections.push(Section { from: x, to: d, energy: 0.4, loud: false });
            a.sections.push(Section { from: d, to: d + 30.0, energy: 0.95, loud: true });
            x = d + 30.0;
        }
        a.sections.push(Section { from: x, to: secs, energy: 0.5, loud: false });
        a
    }

    fn kills(at: &[f64], heavy: usize) -> Vec<Kill> {
        at.iter().enumerate().map(|(i, &at)| Kill { at, weight: if i == heavy { 2.0 } else { 1.0 } }).collect()
    }

    fn random(r: &mut Lcg, secs: f64, n: usize) -> Timeline {
        let mut at: Vec<f64> = (0..n).map(|_| 1.0 + r.next() * (secs - 2.0)).collect();
        at.sort_by(f64::total_cmp);
        let heavy = (r.next() * n as f64) as usize;
        let cuts = (1..(secs / 8.0) as usize).map(|i| i as f64 * 8.0).collect();
        let slow = at.iter().filter(|_| r.next() < 0.2).map(|t| (t - 0.3, t + 0.9)).collect();
        Timeline { secs, kills: kills(&at, heavy), cuts, slow }
    }

    /// What has to hold for any result
    fn check(t: &Timeline, f: &Fit) {
        let mut x = 0.0;
        for s in &f.speed {
            assert_eq!(s.0, x, "a hole in {:?}", f.speed);
            assert!(s.1 > s.0 && s.2 > 0.799 && s.2 < 1.251, "{s:?}");
            let slow = t.slow.iter().any(|w| s.0 > w.0 - 1e-6 && s.1 < w.1 + 1e-6) || t.slow.windows(2).any(|w| s.0 > w[0].0 - 1e-6 && s.1 < w[1].1 + 1e-6 && w[0].1 >= w[1].0);
            assert!(slow || s.2 > 0.899 && s.2 < 1.121, "{s:?} outside slow-mo");
            x = s.1;
        }
        assert_eq!(x, t.secs);
        assert_eq!(f.speed.last().unwrap().2, 1.0);
        assert!((f.secs - map(&f.speed, t.secs)).abs() < 1e-9);
        assert_eq!(f.kills.len(), t.kills.len());
        for k in &f.kills {
            assert!((k.off - (f.offset + k.at - k.beat)).abs() < 1e-9);
            // one speed around the kill, cuts aside
            let near = |c: &f64| (c - k.was).abs() <= CALM;
            for s in &f.speed[1..] {
                assert!((s.0 - k.was).abs() > CALM - 1e-6 || t.cuts.iter().any(near), "speed jumps {:.3} from a kill", s.0 - k.was);
            }
        }
        assert!(f.kills.windows(2).all(|w| w[1].at >= w[0].at));
    }

    /// Distance to the nearest whole beat
    fn beat_off(a: &Analysis, p: f64) -> f64 {
        a.beats.iter().map(|b| (b - p).abs()).fold(f64::INFINITY, f64::min)
    }

    fn pct(v: &mut [f64], p: f64) -> f64 {
        v.sort_by(f64::total_cmp);
        v.get(((v.len() as f64 - 1.0) * p).round() as usize).copied().unwrap_or(0.0) * 1000.0
    }

    /// Fits many random videos and prints the errors
    fn many(name: &str, a: &Analysis, secs: f64, n: usize) -> (f64, f64) {
        let mut r = Lcg(n as u64 * 77 + secs as u64);
        let (mut off, mut whole, mut before) = (Vec::new(), Vec::new(), Vec::new());
        let (mut lo, mut hi, mut slow_lo, mut slow_hi) = (1.0f64, 1.0f64, 1.0f64, 1.0f64);
        let mut div = [0; 5];
        let mut drops = 0;
        const RUNS: usize = if cfg!(debug_assertions) { 12 } else { 60 };
        for _ in 0..RUNS {
            let t = random(&mut r, secs, n);
            let f = fit(a, &t);
            check(&t, &f);
            drops += f.kills.iter().zip(&t.kills).any(|(p, k)| p.drop && k.weight == 2.0) as usize;
            for k in &f.kills {
                off.push(k.off.abs());
                whole.push(beat_off(a, f.offset + k.at));
                before.push(beat_off(a, f.offset + k.was));
                div[k.div as usize] += 1;
            }
            for s in &f.speed {
                if t.slow.iter().any(|w| s.0 < w.1 && s.1 > w.0) {
                    (slow_lo, slow_hi) = (slow_lo.min(s.2), slow_hi.max(s.2));
                } else {
                    (lo, hi) = (lo.min(s.2), hi.max(s.2));
                }
            }
        }
        let all = off.len() as f64 / 100.0;
        let (m, p95) = (pct(&mut off, 0.5), pct(&mut off, 0.95));
        println!(
            "{name:<22} {secs:>4.0} s {n:>2} kills | off median {m:>4.1} p95 {p95:>5.1} max {:>5.1} ms | beat {:>3.0}% half {:>3.0}% quarter {:>3.0}% | to a whole beat median {:>5.1} p95 {:>5.1} (no speed changes {:>5.1} / {:>5.1}) | speed {lo:.2}..{hi:.2} slow {slow_lo:.2}..{slow_hi:.2} | drop {drops}/{RUNS}",
            pct(&mut off, 1.0), div[1] as f64 / all, div[2] as f64 / all, div[4] as f64 / all,
            pct(&mut whole, 0.5), pct(&mut whole, 0.95), pct(&mut before, 0.5), pct(&mut before, 0.95),
        );
        assert_eq!(drops, RUNS);
        (m, p95)
    }

    #[test]
    fn steady_beats() {
        let a = track(400.0, |_| 60.0 / 128.0, &[62.0, 130.0]);
        for (secs, n) in [(15.0, 3), (30.0, 5), (30.0, 10), (60.0, 12), (60.0, 25)] {
            let (m, p95) = many("128 BPM", &a, secs, n);
            assert!(m < 5.0 && p95 < 50.0);
        }
        many("85 BPM", &track(400.0, |_| 60.0 / 85.0, &[62.0]), 30.0, 5);
        many("174 BPM", &track(400.0, |_| 60.0 / 174.0, &[62.0]), 30.0, 5);
    }

    #[test]
    fn drifting_beats() {
        let a = track(400.0, |t| 60.0 / (122.0 + 10.0 * (t / 17.0).sin()), &[62.0, 130.0]);
        for (secs, n) in [(30.0, 5), (60.0, 12)] {
            let (m, p95) = many("112..132 BPM", &a, secs, n);
            assert!(m < 5.0 && p95 < 50.0);
        }
    }

    #[test]
    fn heaviest_on_the_drop() {
        let a = track(200.0, |_| 60.0 / 128.0, &[62.0, 130.0]);
        let t = Timeline { secs: 25.0, kills: kills(&[3.0, 7.7, 12.4, 18.9], 2), ..Default::default() };
        let f = fit(&a, &t);
        check(&t, &f);
        println!("{f:#?}");
        assert!(f.kills[2].drop && f.kills[2].off.abs() < 1e-6 && f.kills[2].beat == a.drops[0]);
        // equal weights: any of them may take it
        let t = Timeline { kills: t.kills.iter().map(|k| Kill { weight: 1.0, ..*k }).collect(), ..t };
        assert!(fit(&a, &t).kills.iter().any(|k| k.drop));
    }

    #[test]
    fn bursts() {
        let a = track(200.0, |_| 60.0 / 128.0, &[62.0]);
        let at = [4.0, 4.31, 4.66, 4.98, 9.0, 14.0, 14.05, 14.3, 14.62, 15.0, 20.2];
        let t = Timeline { secs: 25.0, kills: kills(&at, 8), ..Default::default() };
        let f = fit(&a, &t);
        check(&t, &f);
        for k in &f.kills {
            println!("{:>6.2} -> {:>7.3}  1/{} off {:>6.1} ms {}", k.was, k.at, k.div, k.off * 1000.0, if k.drop { "drop" } else { "" });
        }
        assert!(f.kills[8].drop);
        // the burst keeps its rhythm
        for w in f.kills.windows(2).filter(|w| w[1].was - w[0].was < 0.33) {
            assert!((w[1].at - w[0].at - (w[1].was - w[0].was)).abs() < 1e-9);
        }
    }

    #[test]
    fn drop_too_early() {
        let t = |k: f64| Timeline { secs: 30.0, kills: kills(&[k], 0), ..Default::default() };
        // another drop is there
        let two = track(200.0, |_| 0.5, &[8.0, 100.0]);
        let f = fit(&two, &t(20.0));
        assert!(f.kills[0].drop && f.offset > 0.0 && f.kills[0].beat > 90.0);
        // the only drop is 12 s too early: a bar start instead
        let one = track(200.0, |_| 0.5, &[8.0]);
        let f = fit(&one, &t(20.0));
        println!("drop at 8 s, kill at 20 s: starts at {:.2}, the kill at {:.2}", f.offset, f.offset + f.kills[0].at);
        assert!(!f.kills[0].drop && f.offset >= 0.0 && f.kills[0].off.abs() < 0.005);
        // a short wait: hurry to the kill, then a little silence
        let f = fit(&one, &t(8.0 + 1.5));
        println!("drop at {:.2} s, kill at 9.5 s: starts at {:.2}, speed {:?}", one.drops[0], f.offset, f.speed);
        assert!(f.kills[0].drop && f.offset <= 0.0 && f.offset > -1.5);
        let f = fit(&one, &t(8.0 + 0.7));
        assert!(f.kills[0].drop && f.offset == 0.0);
    }

    #[test]
    fn short_track() {
        let a = track(40.0, |_| 0.5, &[12.0]);
        let t = Timeline { secs: 70.0, kills: kills(&[5.0, 9.3, 20.0, 33.0, 60.0], 1), ..Default::default() };
        let f = fit(&a, &t);
        check(&t, &f);
        println!("40 s track, 70 s video: starts at {:.2}", f.offset);
        assert!(f.offset >= 0.0 && f.offset < 5.0 && f.kills[1].drop);
    }

    #[test]
    fn no_beats() {
        let mut a = track(200.0, |_| 0.5, &[62.0]);
        a.confidence = 0.1;
        let t = Timeline { secs: 25.0, kills: kills(&[3.0, 7.7, 12.4], 2), ..Default::default() };
        let f = fit(&a, &t);
        check(&t, &f);
        assert!(f.kills[2].drop && f.speed == [(0.0, 25.0, 1.0)]);
        (a.beats, a.strength, a.bars) = Default::default();
        assert!(fit(&a, &t).kills[2].drop);
        a.drops.clear();
        let f = fit(&a, &t);
        println!("no beats, no drops: starts at {:.2}", f.offset);
        assert!((f.offset + 12.4 - a.sections[1].from).abs() < 1e-6 && f.kills[0].div == 0);
        assert_eq!(fit(&Analysis::default(), &t).offset, 0.0);
        assert_eq!(fit_at(&a, &t, 33.3).offset, 33.3);
    }

    #[test]
    fn no_kills() {
        let mut a = track(200.0, |_| 0.5, &[62.0]);
        let t = Timeline { secs: 30.0, ..Default::default() };
        let f = fit(&a, &t);
        assert!((f.offset + 10.0 - a.drops[0]).abs() < 1e-6 && f.secs == 30.0);
        (a.drops, a.sections) = Default::default();
        a.curve = (0..2000).map(|i| if (900..1300).contains(&i) { -8.0 } else { -20.0 }).collect();
        assert!((fit(&a, &t).offset - 90.0).abs() < 10.1);
    }

    #[test]
    fn moved_by_hand() {
        let a = track(200.0, |_| 60.0 / 128.0, &[62.0]);
        let mut r = Lcg(5);
        let (mut off, mut moved) = (Vec::new(), Vec::new());
        for _ in 0..100 {
            let t = random(&mut r, 30.0, 6);
            let o = r.next() * 160.0;
            let f = fit_at(&a, &t, o);
            check(&t, &f);
            moved.push((f.offset - o).abs());
            off.extend(f.kills.iter().map(|k| k.off.abs()));
        }
        println!("by hand: off median {:.1} p95 {:.1} ms, start moved by median {:.0} max {:.0} ms", pct(&mut off, 0.5), pct(&mut off, 0.95), pct(&mut moved, 0.5), pct(&mut moved, 1.0));
        assert!(pct(&mut moved, 1.0) <= 262.0);
        // the same place again stays the same
        let t = random(&mut r, 30.0, 6);
        let f = fit(&a, &t);
        assert!((fit_at(&a, &t, f.offset).offset - f.offset).abs() < 0.15);
    }

    #[test]
    fn odd_input() {
        let nan = f64::NAN;
        let a = track(100.0, |_| 0.5, &[30.0]);
        let bad = Analysis { secs: nan, beats: vec![nan, 3.0, 2.0, 2.0, f64::INFINITY, 5.0], strength: vec![f32::NAN], bars: vec![0, 99, 5], confidence: 1.0, drops: vec![nan, 3.0], curve: vec![f32::NAN; 9], sections: vec![Section { from: nan, to: nan, energy: f32::NAN, loud: true }], ..Default::default() };
        let one = Analysis { beats: vec![1.0], confidence: f32::NAN, ..Default::default() };
        let k = vec![Kill { at: nan, weight: 1.0 }, Kill { at: -4.0, weight: f32::NAN }, Kill { at: 99.0, weight: -1.0 }, Kill { at: 2.0, weight: 0.0 }];
        for a in [&a, &bad, &one, &Analysis::default()] {
            for secs in [0.0, nan, -1.0, 0.01, 10.0, f64::INFINITY] {
                for kills in [vec![], k.clone()] {
                    let t = Timeline { secs, kills, cuts: vec![nan, 5.0, -1.0], slow: vec![(nan, 1.0), (3.0, 2.0), (1.0, 4.0), (2.0, 90.0)] };
                    for f in [fit(a, &t), fit_at(a, &t, nan), fit_at(a, &t, -1e9), fit_at(a, &t, 1e9), fit_at(a, &t, 1.0)] {
                        assert!(f.offset.is_finite() && f.secs.is_finite() && f.kills.iter().all(|k| k.off.is_finite() && k.at.is_finite()), "{f:?}");
                    }
                }
            }
        }
        assert_eq!(map(&[], 3.0), 3.0);
        assert!(compose(&[(1.0, None, 0.0), (1.0, Some(0.0), 1.0)], &[(0.0, 1.0, 1.0)]).len() <= 2);
    }

    /// Second of the recording that plays at x of the output
    fn source(segs: &[(f64, Option<f64>, f64)], mut x: f64) -> f64 {
        for &(from, to, f) in segs {
            let l = to.map_or(f64::INFINITY, |t| (t - from) / f);
            if x < l {
                return from + x * f;
            }
            x -= l;
        }
        f64::NAN
    }

    #[test]
    fn map_and_compose_agree() {
        let a = track(400.0, |_| 60.0 / 128.0, &[62.0]);
        let mut r = Lcg(11);
        let (mut worst, mut points) = (0.0f64, 0);
        for n in 0..50 {
            let t = random(&mut r, 40.0, 9);
            let f = fit(&a, &t);
            // the clip's own cuts and speeds; the last one is open every other time
            let (mut segs, mut rec, mut left) = (Vec::new(), 5.0, t.secs);
            while left > 0.0 {
                let own = [1.0, 0.5, 0.25, 2.0][(r.next() * 4.0) as usize];
                let l = (1.0 + r.next() * 9.0).min(left);
                left -= l;
                segs.push((rec, if left <= 0.0 && n % 2 == 0 { None } else { Some(rec + l * own) }, own));
                rec += l * own + 20.0 * r.next();
            }
            let c = compose(&segs, &f.speed);
            assert!(c.iter().all(|s| s.1.is_none_or(|e| e - s.0 > 1e-7)));
            assert_eq!(c.iter().filter(|s| s.1.is_none()).count(), 1 - n % 2);
            for i in 0..4000 {
                let x = t.secs * (i as f64 + 0.5) / 4000.0;
                let (want, got) = (source(&segs, x), source(&c, map(&f.speed, x)));
                // right at a cut rounding may pick the other side of it
                if segs.iter().any(|s| s.1.is_some_and(|e| (e - want).abs() < 1e-6 || (s.0 - want).abs() < 1e-6)) {
                    continue;
                }
                worst = worst.max((want - got).abs());
                points += 1;
            }
        }
        println!("map and compose: {points} points, worst difference {worst:.2e} s");
        assert!(worst < 1e-6);
    }

    #[test]
    fn fast_enough() {
        let mut a = track(600.0, |_| 60.0 / 174.0, &[62.0, 130.0, 200.0, 260.0, 300.0]);
        let mut r = Lcg(3);
        for (secs, n) in [(5.0, 1), (60.0, 12), (300.0, 60), (300.0, 10)] {
            for drops in [true, false] {
                if !drops {
                    a.drops.clear();
                }
                let t = random(&mut r, secs, n);
                let s = std::time::Instant::now();
                let f = fit(&a, &t);
                let one = s.elapsed();
                let s = std::time::Instant::now();
                fit_at(&a, &t, f.offset);
                println!("{secs} s, {n} kills, drops {drops}: fit {one:.1?}, fit_at {:.1?}", s.elapsed());
                assert!(cfg!(debug_assertions) || one.as_millis() < 50);
            }
            a.drops = vec![a.beats[180], a.beats[400]];
        }
    }
}
