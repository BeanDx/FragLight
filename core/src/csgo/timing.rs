// When the clip changes from one game to the other, and with which transition.
// One switch: in a gap between two kills that can hold it, starting on the kill before the gap, so there are kills in
// both games. Of several gaps the one closest to the middle of the clip. Without one (a double kill with one shot, a fast spray) it is over just before the first kill, and all
// kills happen in the second game.
// Several switches, or several moments behind each other: they divide the whole clip into parts of about the same length,
// each starts on a kill, and every part gets a kill if there are enough.
// On every kill: a switch starts on each of them, kills too close together share one.
// Neighbours never have the same transition, and none comes twice as long as there are others.
use super::{FPS, MARGIN, Play};
use clipforge_transition::{Span, Split, Style, Switch, Turn};

/// Frames that stay clean before the shot: the victim usually comes into view here
const EARLY: usize = 16;
/// Clean frames between two switches, and after the last one
const APART: usize = 8;
const TAIL: usize = 40;
/// Recorded frames that go by while the time runs down on a kill and runs up again: the hit is still seen
const SLOW: usize = 18;
/// Frames of the video for a transition while the time stands still
const FROZEN: (usize, usize) = (46, 72);
/// Frames of a turn of the split screen, and of the line coming in and going out
const TURN: usize = 52;
const LINE: usize = 45;
/// The arrows at their best, the longest transition, and a length that suits all the others
const BEST: usize = 96;
const GOOD: usize = 70;

/// Kill on the list of a moment: number of the moment, number of the kill in it
pub type At = (usize, usize);

/// How many switches a clip gets, and where
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Turns {
    /// as many as there are moments
    #[default]
    Auto,
    Count(usize),
    /// chosen by hand
    Kills(Vec<At>),
}

/// What the player asked for
#[derive(Debug, Clone, Default)]
pub struct Wish {
    pub play: Play,
    /// the time stands still during a switch
    pub freeze: bool,
    /// for Play::One
    pub turns: Turns,
    /// Transitions of the switches in their order, None or missing: chosen here
    pub styles: Vec<Option<Style>>,
    /// another number, another mix of transitions
    pub seed: u64,
}

impl Wish {
    fn style(&self, i: usize) -> Option<Style> {
        self.styles.get(i).copied().flatten()
    }
}

/// One recorded moment, in frames from its start
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Moment {
    pub kills: Vec<f64>,
    pub frames: usize,
}

impl Moment {
    /// Frames with a kill, in their order
    fn at(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.kills.iter().map(|k| k.ceil() as usize).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cut {
    pub switches: Vec<Switch>,
    pub split: Option<Split>,
}

impl Cut {
    /// Everything here is planned in frames at 60 fps: the same with `n` times as many
    pub fn finer(mut self, n: usize) -> Cut {
        for s in &mut self.switches {
            s.span = Span { start: s.span.start * n, rec: s.span.rec * n, len: s.span.len * n, ..s.span };
        }
        if let Some(s) = &mut self.split {
            let more = |v: (usize, usize)| (v.0 * n, v.1 * n);
            (s.enter, s.leave) = (more(s.enter), more(s.leave));
            s.turns.iter_mut().for_each(|t| (t.at, t.len) = (t.at * n, t.len * n));
        }
        self
    }

    /// First and last recorded frame of every switch
    pub fn windows(&self) -> Vec<(usize, usize)> {
        self.switches.iter().map(|s| (s.span.start, s.span.start + s.span.rec - 1)).collect()
    }
}

/// The moments as one clip: its kills, its frames and its plan
pub fn whole(moments: &[Moment], cuts: &[Cut]) -> (Moment, Cut) {
    let (mut all, mut cut) = (Moment::default(), Cut::default());
    for (m, c) in moments.iter().zip(cuts) {
        let from = all.frames;
        all.kills.extend(m.kills.iter().map(|k| k + from as f64));
        cut.switches.extend(c.switches.iter().map(|s| Switch { span: Span { start: s.span.start + from, ..s.span }, ..*s }));
        if let Some(s) = &c.split {
            let turns = s.turns.iter().map(|t| Turn { at: t.at + from, ..*t });
            match &mut cut.split {
                Some(all) => all.turns.extend(turns),
                None => cut.split = Some(Split { turns: turns.collect(), ..s.clone() }),
            }
        }
        all.frames += m.frames;
    }
    (all, cut)
}

/// Gives the moments the lengths that the switches have in the plan of the whole clip
pub fn lengths(whole: &Cut, cuts: &mut [Cut]) {
    let mine = cuts.iter_mut().flat_map(|c| &mut c.switches);
    mine.zip(&whole.switches).for_each(|(s, w)| s.span.len = w.span.len);
}

/// The kills on which the plan changes the games. `true`: it is over before that kill
pub fn chain(moments: &[Moment], cuts: &[Cut]) -> Vec<(At, bool)> {
    let one = |(i, (m, c)): (usize, (&Moment, &Cut))| {
        let find = |at: usize| m.kills.iter().position(|k| k.ceil() as usize == at);
        let kill = |s: &Switch| match find(s.span.start) {
            Some(k) => Some(((i, k), false)),
            None => m.at().into_iter().find(|k| *k > s.span.start).or(m.at().last().copied()).and_then(find).map(|k| ((i, k), true)),
        };
        c.switches.iter().filter_map(kill).collect::<Vec<_>>()
    };
    moments.iter().zip(cuts).enumerate().flat_map(one).collect()
}

/// A plan for every moment. None: there is no room for a switch, a moment ends too soon
pub fn plan(moments: &[Moment], w: &Wish) -> Option<Vec<Cut>> {
    if moments.is_empty() {
        return None;
    }
    if w.play == Play::Split {
        return moments.iter().map(|m| split(&m.at(), m.frames).map(|s| Cut { switches: Vec::new(), split: Some(s) })).collect();
    }
    let spots = if w.play == Play::Every { every(moments, w) } else { chosen(moments, w) };
    // a single switch in a single moment has its own rules
    if let Some(spots) = spots.filter(|s| moments.len() > 1 || s.len() > 1 || w.play == Play::Every) {
        return Some(filled(moments, &spots, w));
    }
    let [m] = moments else { return None };
    let kill = match &w.turns {
        Turns::Kills(v) if w.play == Play::One => v.first().map(|k| k.1),
        _ => None,
    };
    let one = if w.freeze { frozen(&m.kills, &m.at(), m.frames, kill, w) } else { single(&m.kills, m.frames, kill, w) };
    let s = one.filter(|s| s.span.start + s.span.rec + MARGIN <= m.frames && (s.span.stop || s.span.len >= s.style.frames().0))?;
    Some(vec![Cut { switches: vec![s], split: None }])
}

/// A place for a switch: its moment, its first frame there and the recorded frames it may take
#[derive(Debug, Clone, Copy, PartialEq)]
struct Spot {
    moment: usize,
    start: usize,
    room: usize,
}

/// Fewest recorded frames of a switch
fn least(w: &Wish) -> usize {
    if w.freeze { SLOW } else { Style::ALL.iter().map(|s| s.frames().0).min().unwrap_or(0) }
}

/// The switches of a clip with several of them. None: nothing fits
fn chosen(moments: &[Moment], w: &Wish) -> Option<Vec<Spot>> {
    match &w.turns {
        Turns::Kills(v) => Some(by_hand(moments, v, least(w))).filter(|v| !v.is_empty()),
        Turns::Auto if moments.len() == 1 => None,
        Turns::Auto => divided(moments, moments.len(), least(w)),
        Turns::Count(n) => divided(moments, (*n).max(1), least(w)),
    }
}

/// On the kills that were chosen. One without room behind it is over before its kill
fn by_hand(moments: &[Moment], list: &[At], least: usize) -> Vec<Spot> {
    let mut spots = Vec::new();
    for (moment, m) in moments.iter().enumerate() {
        let all = m.at();
        let mut mine: Vec<usize> = list.iter().filter(|k| k.0 == moment).filter_map(|k| m.kills.get(k.1)).map(|k| k.ceil() as usize).filter(|k| *k < m.frames).collect();
        mine.sort_unstable();
        mine.dedup();
        // from the last one back: where the next switch starts
        let mut next = m.frames + APART - MARGIN;
        let mut own = Vec::new();
        for (i, &at) in mine.iter().enumerate().rev() {
            let free = next.saturating_sub(APART + at);
            let gap = all.iter().find(|k| **k > at).map_or(free, |k| (k - at).min(free));
            let before = || {
                let end = at.saturating_sub(EARLY);
                // on the kill before, or behind the switch there
                let from = all.iter().rfind(|k| **k < at).map_or(0, |k| if i > 0 && mine[i - 1] == *k { k + least + APART } else { *k });
                let start = from.max(end.saturating_sub(BEST));
                (end >= start + least && end + APART <= next).then(|| (start, end - start))
            };
            let spot = if gap >= least { Some((at, gap)) } else { before().or_else(|| (free >= least).then_some((at, free))) };
            if let Some((start, room)) = spot {
                own.push(Spot { moment, start, room });
                next = start;
            }
        }
        spots.extend(own.into_iter().rev());
    }
    spots
}

/// `n` switches that divide the clip into parts of about the same length, or as many as there is room for
fn divided(moments: &[Moment], n: usize, least: usize) -> Option<Vec<Spot>> {
    /// what counts like frames away from the best place: a part without a kill, one behind the last switch, a switch
    /// that isn't on a kill
    const EMPTY: usize = 120;
    const EMPTY_END: usize = 100;
    const OFF: usize = 130;
    let mut spots: Vec<(Spot, usize, usize)> = Vec::new();
    let (mut kills, mut total) = (Vec::new(), 0);
    for (moment, m) in moments.iter().enumerate() {
        let at = m.at();
        let end = at.first().map_or(0, |k| k.saturating_sub(EARLY));
        if end >= least {
            let room = end.min(BEST);
            spots.push((Spot { moment, start: end - room, room }, total + end - room, OFF + 4 * GOOD.saturating_sub(room)));
        }
        for (i, &k) in at.iter().enumerate() {
            let free = (m.frames + APART).saturating_sub(TAIL + APART + k);
            let room = at.get(i + 1).map_or(free, |n| (n - k).min(free));
            if room >= least {
                spots.push((Spot { moment, start: k, room }, total + k, 4 * GOOD.saturating_sub(room)));
            }
        }
        kills.extend(at.iter().map(|k| k + total));
        total += m.frames;
    }
    // kills in (a, b]: the one a switch starts on is still seen in the old game
    let none = |a: Option<usize>, b: usize| !kills.iter().any(|k| a.is_none_or(|a| *k > a) && *k <= b);
    let close = |a: &Spot, b: &Spot| a.moment == b.moment && b.start < a.start + least + APART;
    for n in (1..=n.min(spots.len())).rev() {
        let cost = |i: usize, turn: usize| spots[i].1.abs_diff(total * (turn + 1) / (n + 1)) + spots[i].2;
        let mut ways: Vec<Vec<Option<(usize, usize)>>> = vec![(0..spots.len()).map(|i| Some((cost(i, 0) + if none(None, spots[i].1) { EMPTY } else { 0 }, 0))).collect()];
        for turn in 1..n {
            let last = &ways[turn - 1];
            let best = |i: usize| {
                let from = (0..i).filter(|j| !close(&spots[*j].0, &spots[i].0));
                from.filter_map(|j| Some((last[j]?.0 + if none(Some(spots[j].1), spots[i].1) { EMPTY } else { 0 }, j))).min().map(|(c, j)| (c + cost(i, turn), j))
            };
            let row = (0..spots.len()).map(best).collect();
            ways.push(row);
        }
        let end = |i: usize| if none(Some(spots[i].1), total) { EMPTY_END } else { 0 };
        let Some((_, mut i)) = (0..spots.len()).filter_map(|i| Some((ways[n - 1][i]?.0 + end(i), i))).min() else { continue };
        let mut out = Vec::new();
        for turn in (0..n).rev() {
            out.push(spots[i].0);
            i = ways[turn][i].map_or(0, |w| w.1);
        }
        out.reverse();
        // the next one may start on the very next kill
        for i in 1..out.len() {
            let next = out[i];
            let s = &mut out[i - 1];
            if s.moment == next.moment { s.room = s.room.min(next.start - APART - s.start); }
        }
        return Some(out);
    }
    None
}

/// The plan of every moment from the places of its switches
fn filled(moments: &[Moment], spots: &[Spot], w: &Wish) -> Vec<Cut> {
    let mut cuts = vec![Cut::default(); moments.len()];
    let rooms: Vec<usize> = spots.iter().map(|s| if w.freeze { usize::MAX } else { s.room }).collect();
    for (s, style) in spots.iter().zip(styles(&rooms, w)) {
        let Some(style) = style else { continue };
        let len = style.frames().1.min(s.room);
        cuts[s.moment].switches.push(if w.freeze { hold(s.start, style) } else { Switch { style, span: Span { start: s.start, rec: len, len, stop: false } } });
    }
    cuts
}

fn single(kills: &[f64], frames: usize, kill: Option<usize>, w: &Wish) -> Option<Switch> {
    let get = |style: Style| {
        let (start, len, fits) = pick(kills, frames, kill, style.frames());
        (Switch { style, span: Span { start, rec: len, len, stop: false } }, fits)
    };
    if let Some(style) = w.style(0) {
        return Some(get(style).0);
    }
    let build = get(Style::Build);
    // the one that comes closest to its best length
    let lost = |s: &Switch| s.style.frames().1.saturating_sub(s.span.len) * 100 / s.style.frames().1;
    let other = || shuffled(w.seed).into_iter().map(get).filter(|s| s.1).map(|s| s.0).min_by_key(lost);
    if build.1 { Some(build.0) } else { other().or(Some(build.0)) }
}

/// First frame and length of a single switch, and whether no kill falls into it. `want` is the kill chosen by hand
fn pick(kills: &[f64], frames: usize, want: Option<usize>, (short, full): (usize, usize)) -> (usize, usize, bool) {
    let mut k: Vec<usize> = kills.iter().map(|x| x.ceil() as usize).collect();
    let chosen = want.and_then(|i| k.get(i).copied());
    k.sort_unstable();
    k.dedup();
    let gap = |i: usize| k.get(i + 1).map(|b| b - k[i]);
    let on_kill = |i: usize| gap(i).filter(|g| *g >= short).map(|g| (k[i], if g + 10 >= full { full } else { g }, true));
    let before = |at: usize| {
        let end = at.saturating_sub(EARLY);
        (end >= short).then(|| (end.saturating_sub(full), end.min(full), true))
    };
    let after = |at: usize| {
        let len = full.min(frames.saturating_sub(at + MARGIN));
        (at, len, len >= short && k.iter().all(|x| *x <= at || x + 10 >= at + len))
    };
    if let Some(at) = chosen {
        let i = k.iter().position(|x| *x == at).unwrap_or(0);
        let free = i == 0 || at - k[i - 1] >= short + EARLY;
        return on_kill(i).or_else(|| before(at).filter(|_| free)).unwrap_or(after(at));
    }
    // every frame that is missing in a short gap counts like four frames of distance
    let far = |s: &(usize, usize, bool)| s.0.abs_diff(frames / 2) + 4 * (full - s.1);
    (0..k.len()).filter_map(on_kill).min_by_key(far).or_else(|| k.first().and_then(|a| before(*a))).unwrap_or_else(|| after(k.first().copied().unwrap_or(0)))
}

fn hold(start: usize, style: Style) -> Switch {
    Switch { style, span: Span { start, rec: SLOW, len: style.frames().1.clamp(FROZEN.0, FROZEN.1), stop: true } }
}

/// A single switch while the time stands still: on the chosen kill, or on the one closest to the middle of the clip
/// that leaves a kill for the second game
fn frozen(kills: &[f64], at: &[usize], frames: usize, kill: Option<usize>, w: &Wish) -> Option<Switch> {
    let chosen = kill.and_then(|i| kills.get(i)).map(|k| k.ceil() as usize);
    let auto = || at.windows(2).filter(|k| k[1] - k[0] >= SLOW + APART).map(|k| k[0]).min_by_key(|k| k.abs_diff(frames / 2)).or(at.last().copied());
    let start = chosen.or_else(auto)?.min(frames.checked_sub(MARGIN + SLOW)?);
    Some(hold(start, w.style(0).unwrap_or(Style::Build)))
}

/// All transitions in an order that depends on the seed
fn shuffled(seed: u64) -> Vec<Style> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x2545_F491_4F6C_DD1D;
    let mut v = Style::ALL.to_vec();
    for i in (1..v.len()).rev() {
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        v.swap(i, (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % (i + 1));
    }
    v
}

/// A switch on every kill that leaves room for one. None: there is none
fn every(moments: &[Moment], w: &Wish) -> Option<Vec<Spot>> {
    let least = least(w);
    let mut all = Vec::new();
    for (moment, m) in moments.iter().enumerate() {
        // from the last kill back: up to the next switch
        let (mut next, mut spots) = ((m.frames + APART).saturating_sub(TAIL), Vec::new());
        for &start in m.at().iter().rev() {
            let room = next.saturating_sub(APART + start);
            if room >= least {
                spots.push(Spot { moment, start, room });
                next = start;
            }
        }
        all.extend(spots.into_iter().rev());
    }
    Some(all).filter(|a| !a.is_empty())
}

/// A transition for every room, each as close to its best length as possible. None: nothing fits there
fn styles(rooms: &[usize], w: &Wish) -> Vec<Option<Style>> {
    let fits = |i: usize, s: Style| rooms[i] >= s.frames().0;
    let mut out: Vec<Option<Style>> = vec![None; rooms.len()];
    (0..rooms.len()).for_each(|i| out[i] = w.style(i).filter(|s| fits(i, *s)));
    // the arrows are the best one for a clip with one switch
    if w.play != Play::Every && rooms.len() == 1 && out[0].is_none() { out[0] = Some(Style::Build).filter(|s| fits(0, *s)); }
    let taken: Vec<Style> = out.iter().copied().flatten().collect();
    let mut list: Vec<Style> = shuffled(w.seed).into_iter().filter(|s| !taken.contains(s)).collect();
    if list.is_empty() { list = shuffled(w.seed); }
    let open: Vec<usize> = (0..rooms.len()).filter(|i| out[*i].is_none()).collect();
    for part in open.chunks(list.len()) {
        for (i, s) in part.iter().zip(mixed(part, rooms, &list, &out)) { out[*i] = s; }
    }
    // little room again and again: the short ones come back
    for i in open {
        if out[i].is_none() {
            let beside = [i.checked_sub(1), Some(i + 1)].map(|j| j.and_then(|j| out.get(j).copied().flatten()));
            out[i] = shuffled(w.seed).into_iter().find(|s| fits(i, *s) && !beside.contains(&Some(*s)));
        }
    }
    out
}

/// Different transitions of the list for these rooms, none like the one that is next to it already
fn mixed(part: &[usize], rooms: &[usize], list: &[Style], out: &[Option<Style>]) -> Vec<Option<Style>> {
    // cost of a transition in a room: the share of its length it loses, then the order of the seed
    let cost = |i: usize, j: usize| -> Option<u64> {
        let (at, s) = (part[i], list[j]);
        let (fewest, best) = s.frames();
        let beside = [at.checked_sub(1), Some(at + 1)].iter().flatten().any(|n| out.get(*n) == Some(&Some(s)));
        if rooms[at] < fewest || beside {
            return None;
        }
        Some((best.saturating_sub(rooms[at]) * 1000 / best) as u64 * 64 + (i + j) as u64 % list.len() as u64)
    };
    const SKIP: u64 = 1 << 32;
    // best way to fill the rooms from i on, by the set of transitions that are used up
    let sets = 1usize << list.len();
    let mut best = vec![(0u64, None); sets];
    let mut ways = Vec::new();
    for i in (0..part.len()).rev() {
        let now: Vec<(u64, Option<usize>)> = (0..sets)
            .map(|used| {
                let free = (0..list.len()).filter(|j| used & (1 << j) == 0);
                free.filter_map(|j| Some((cost(i, j)? + best[used | 1 << j].0, Some(j)))).chain([(SKIP + best[used].0, None)]).min_by_key(|c| c.0).unwrap_or((0, None))
            })
            .collect();
        ways.push(now.clone());
        best = now;
    }
    let mut used = 0;
    ways.iter()
        .rev()
        .map(|w| {
            let j = w[used].1?;
            used |= 1 << j;
            Some(list[j])
        })
        .collect()
}

/// Both games at once: the line comes in before the first kill, turns on every kill and leaves a second before the end
fn split(kills: &[usize], frames: usize) -> Option<Split> {
    let second = FPS as usize;
    let first = kills.first().copied()?;
    let enter = (first.saturating_sub(LINE + 12).min(second * 8 / 5), LINE);
    // kills with one shot are one turn
    let mut at: Vec<usize> = Vec::new();
    for k in kills {
        if at.last().is_none_or(|a| k - a > 10) {
            at.push(*k);
        }
    }
    let out = frames.checked_sub(LINE + 1)?;
    // it always comes to rest upright: lying down it would cut the weapon, whose reloads look different in the two games
    let by = 180.0;
    // a turn that would run into the end is quicker
    let turns: Vec<Turn> = at.into_iter().map(|at| Turn { at, len: TURN.min(out.saturating_sub(at + 4)), by }).filter(|t| t.len >= 20).collect();
    let end = turns.iter().map(|t| t.at + t.len).max().unwrap_or(0).max(enter.0 + enter.1) + 4;
    if end > out {
        return None;
    }
    Some(Split { enter, leave: (out.saturating_sub(second).max(end), LINE), turns })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plan of a clip from one moment
    fn plan(kills: &[f64], frames: usize, w: &Wish) -> Option<Cut> {
        super::plan(&[Moment { kills: kills.to_vec(), frames }], w).map(|mut v| v.remove(0))
    }

    fn on(kill: Option<usize>) -> Turns {
        kill.map_or(Turns::Auto, |k| Turns::Kills(vec![(0, k)]))
    }

    fn wish(play: Play) -> Wish {
        Wish { play, seed: 130221, ..Default::default() }
    }

    fn spans(c: &Cut) -> Vec<(usize, usize, usize)> {
        c.switches.iter().map(|s| (s.span.start, s.span.rec, s.span.len)).collect()
    }

    /// What every plan has to keep to
    fn holds(c: &Cut, frames: usize) {
        let mut free = 0;
        for s in &c.switches {
            assert!(s.span.start >= free && s.span.rec >= 1 && s.span.len >= 24, "{c:?}");
            free = s.span.start + s.span.rec + APART;
        }
        assert!(free - APART + MARGIN <= frames, "{c:?}");
        assert!(c.switches.windows(2).all(|s| s[0].style != s[1].style), "{c:?}");
    }

    #[test]
    fn one_switch() {
        let pick = |k: &[f64], frames, kill| {
            let c = plan(k, frames, &Wish { turns: on(kill), ..wish(Play::One) }).unwrap();
            assert_eq!(c.switches[0].style, Style::Build);
            assert_eq!(c.switches[0].span.rec, c.switches[0].span.len);
            (c.switches[0].span.start, c.switches[0].span.rec)
        };
        assert_eq!(pick(&[360.0, 446.25, 540.0], 780, None), (360, 96));
        assert_eq!(pick(&[360.0, 510.94, 667.5], 847, None), (360, 96));
        // a whole round: on the kill closest to the middle
        assert_eq!(pick(&[360.0, 1586.25, 3027.2, 3729.4], 3939, None), (1587, 96));
        // one shot, two kills: over before the shot
        assert_eq!(pick(&[360.0, 360.0], 600, None), (248, 96));
        assert_eq!(pick(&[360.0], 600, None), (248, 96));
        assert_eq!(pick(&[360.0, 385.0, 410.0], 700, None), (248, 96));
        assert_eq!(pick(&[360.0, 380.0, 520.0, 540.0], 800, None), (380, 96));
        // chosen by hand
        assert_eq!(pick(&[360.0, 510.94, 667.5], 847, Some(0)), (360, 96));
        assert_eq!(pick(&[360.0, 510.94, 667.5], 847, Some(2)), (556, 96));
        // too early in the clip for anything before it
        assert_eq!(pick(&[40.0], 300, None), (40, 96));
    }

    #[test]
    fn a_shorter_one_where_the_arrows_have_no_room() {
        let k = [360.0, 400.0, 440.0];
        let c = plan(&k, 700, &Wish { turns: on(Some(1)), ..wish(Play::One) }).unwrap();
        let s = c.switches[0];
        assert!(s.span.start == 400 && (40..=50).contains(&s.span.len) && s.style.frames().0 <= 40, "{s:?}");
        let c = plan(&k, 700, &Wish { turns: on(Some(1)), styles: vec![Some(Style::Scan)], ..wish(Play::One) }).unwrap();
        assert_eq!((c.switches[0].style, spans(&c)[0]), (Style::Scan, (400, 40, 40)));
        // the player dies right after the kill
        assert_eq!(plan(&[30.0], 45, &wish(Play::One)), None);
    }

    #[test]
    fn a_switch_on_every_kill() {
        // an ace with a quick start
        let k = [360.0, 400.5, 470.0, 600.0, 760.0];
        for seed in 0..200 {
            let c = plan(&k, 970, &Wish { seed, ..wish(Play::Every) }).unwrap();
            holds(&c, 970);
            assert_eq!(c.switches.iter().map(|s| s.span.start).collect::<Vec<_>>(), [360, 401, 470, 600, 760]);
            assert_eq!(c.switches[0].span.len, 33);
        }
        let mixes: std::collections::HashSet<_> = (0..200).map(|seed| plan(&k, 970, &Wish { seed, ..wish(Play::Every) }).unwrap().switches.iter().map(|s| s.style).collect::<Vec<_>>()).collect();
        assert!(mixes.len() > 4, "{}", mixes.len());
        // every switch has its own, and one without room for it gets another
        let c = plan(&k, 970, &Wish { styles: vec![Some(Style::Gyro)], ..wish(Play::Every) }).unwrap();
        assert_eq!(c.switches[0].style, Style::Gyro);
        let c = plan(&k, 970, &Wish { styles: vec![Some(Style::Build), Some(Style::Build), None, Some(Style::Cubes)], ..wish(Play::Every) }).unwrap();
        assert!(c.switches[0].style != Style::Build && c.switches[1].style == Style::Build && c.switches[3].style == Style::Cubes);
        holds(&c, 970);
    }

    #[test]
    fn close_kills_share_a_switch() {
        let starts = |k: &[f64], frames| {
            let c = plan(k, frames, &wish(Play::Every)).unwrap();
            holds(&c, frames);
            c.switches.iter().map(|s| s.span.start).collect::<Vec<_>>()
        };
        assert_eq!(starts(&[360.0, 360.0], 600), [360]);
        assert_eq!(starts(&[360.0, 372.0, 384.0], 600), [384]);
        assert_eq!(starts(&[360.0, 372.0, 500.0], 710), [372, 500]);
        // no room behind the last one: the player dies
        assert_eq!(starts(&[360.0, 450.0], 500), [360]);
        // nor behind the only one: before it
        assert_eq!(starts(&[360.0], 400), [248]);
        assert_eq!(starts(&[10.0], 300), [10]);
        // a spray with little time between the kills: some of them go without
        holds(&plan(&[100.0, 133.0, 166.0, 199.0, 232.0, 265.0], 500, &wish(Play::Every)).unwrap(), 500);
        holds(&plan(&(0..12).map(|i| 100.0 + 80.0 * i as f64).collect::<Vec<_>>(), 1200, &wish(Play::Every)).unwrap(), 1200);
    }

    #[test]
    fn the_time_stands_still() {
        let f = |play, kill| Wish { freeze: true, turns: on(kill), ..wish(play) };
        let c = plan(&[360.0, 372.0, 500.2], 710, &f(Play::Every, None)).unwrap();
        holds(&c, 710);
        assert_eq!(c.windows(), [(372, 389), (501, 518)]);
        assert!(c.switches.iter().all(|s| (46..=72).contains(&s.span.len)));
        // both games have a kill
        assert_eq!(plan(&[360.0, 500.0, 700.0], 910, &f(Play::One, None)).unwrap().windows(), [(500, 517)]);
        assert_eq!(plan(&[360.0, 1586.25, 3027.2, 3729.4], 3939, &f(Play::One, None)).unwrap().windows(), [(1587, 1604)]);
        assert_eq!(plan(&[360.0, 500.0, 700.0], 910, &f(Play::One, Some(2))).unwrap().windows(), [(700, 717)]);
        assert_eq!(plan(&[360.0, 360.0], 570, &f(Play::One, None)).unwrap().windows(), [(360, 377)]);
        assert_eq!(plan(&[360.0], 380, &f(Play::Every, None)).unwrap().windows(), [(352, 369)]);
    }

    fn moments(list: &[(&[f64], usize)]) -> Vec<Moment> {
        list.iter().map(|(k, frames)| Moment { kills: k.to_vec(), frames: *frames }).collect()
    }

    /// Plans the clip, checks every moment of it and returns the kills of the switches
    fn turns(m: &[Moment], w: &Wish) -> Vec<(At, bool)> {
        let cuts = super::plan(m, w).unwrap();
        assert_eq!(cuts.len(), m.len());
        cuts.iter().zip(m).filter(|c| !c.0.switches.is_empty()).for_each(|(c, m)| holds(c, m.frames));
        let all = whole(m, &cuts).1;
        assert!(all.switches.windows(2).all(|s| s[0].style != s[1].style), "{all:?}");
        chain(m, &cuts)
    }

    #[test]
    fn two_moments_go_there_and_back() {
        let one = |n| Wish { turns: Turns::Count(n), ..wish(Play::One) };
        // three kills and two: CS2, then CS:GO a little before the middle, then CS2 again
        let m = moments(&[(&[360.0, 510.0, 700.0], 910), (&[360.0, 560.0], 770)]);
        assert_eq!(turns(&m, &wish(Play::One)), [((0, 1), false), ((1, 0), false)]);
        // one switch is in the middle of both
        assert_eq!(turns(&m, &one(1)), [((0, 2), false)]);
        assert_eq!(turns(&m, &one(3)), [((0, 0), false), ((0, 2), false), ((1, 0), false)]);
        // more than there is room for
        assert_eq!(turns(&m, &one(20)).len(), 7);
        // one kill each
        let m = moments(&[(&[360.0], 570), (&[360.0], 570)]);
        assert_eq!(turns(&m, &wish(Play::One)), [((0, 0), false), ((1, 0), false)]);
        let stop = Wish { freeze: true, ..wish(Play::One) };
        assert_eq!(turns(&m, &stop), [((0, 0), false), ((1, 0), false)]);
        // three moments and one switch: two of them stay in one game
        let m = moments(&[(&[360.0, 500.0], 710), (&[360.0, 500.0], 710), (&[360.0], 570)]);
        assert_eq!(turns(&m, &one(1)), [((1, 0), false)]);
        // a moment that ends right after its kill
        let m = moments(&[(&[360.0], 366), (&[360.0, 500.0], 710)]);
        assert_eq!(turns(&m, &wish(Play::One)), [((0, 0), true), ((1, 0), false)]);
        assert!(super::plan(&moments(&[(&[20.0], 30), (&[20.0], 30)]), &wish(Play::One)).is_none());
    }

    #[test]
    fn switches_by_hand() {
        let hand = |v: &[At]| Wish { turns: Turns::Kills(v.to_vec()), ..wish(Play::One) };
        let m = moments(&[(&[360.0, 510.0, 700.0], 910), (&[360.0, 385.0, 410.0], 620)]);
        assert_eq!(turns(&m, &hand(&[(1, 2), (0, 0), (0, 2)])), [((0, 0), false), ((0, 2), false), ((1, 2), false)]);
        // a spray: no room for three
        assert_eq!(turns(&m, &hand(&[(1, 0), (1, 1), (1, 2)])).len(), 2);
        // two in one moment
        let one = moments(&[(&[360.0, 510.0, 700.0], 910)]);
        assert_eq!(turns(&one, &hand(&[(0, 0), (0, 1)])), [((0, 0), false), ((0, 1), false)]);
        // styles by number, and one that has no room there
        let w = Wish { styles: vec![Some(Style::Cubes), Some(Style::Cubes)], ..hand(&[(0, 0), (0, 1)]) };
        assert!(super::plan(&one, &w).unwrap()[0].switches.iter().all(|s| s.style == Style::Cubes));
        let w = Wish { styles: vec![None, Some(Style::Build)], ..hand(&[(1, 0), (1, 1)]) };
        assert!(super::plan(&m, &w).unwrap()[1].switches.iter().all(|s| s.span.len >= s.style.frames().0));
        // nothing chosen, or a kill that isn't there
        assert!(super::plan(&m, &hand(&[(5, 5)])).is_none());
    }

    #[test]
    fn many_kills_of_several_moments() {
        let k: Vec<f64> = (0..5).map(|i| 360.0 + 110.0 * i as f64).collect();
        let m = moments(&[(&k, 1010), (&k, 1010), (&k, 1010)]);
        for seed in 0..100 {
            assert_eq!(turns(&m, &Wish { seed, ..wish(Play::Every) }).len(), 15);
            assert_eq!(turns(&m, &Wish { seed, turns: Turns::Count(6), ..wish(Play::One) }).len(), 6);
        }
        let cuts = super::plan(&m, &wish(Play::Split)).unwrap();
        assert!(cuts.iter().all(|c| c.split.as_ref().is_some_and(|s| s.turns.len() == 5)));
        let (all, cut) = whole(&m, &cuts);
        assert_eq!((all.frames, all.kills[5], cut.split.unwrap().turns[5].at), (3030, 1370.0, 1370));
    }

    #[test]
    fn lengths_go_back_to_the_moments() {
        let m = moments(&[(&[360.0, 510.0, 700.0], 910), (&[360.0, 560.0], 770)]);
        let mut cuts = super::plan(&m, &wish(Play::One)).unwrap();
        let mut all = whole(&m, &cuts).1;
        assert_eq!(all.switches[1].span.start, 910 + 360);
        all.switches[1].span.len = 77;
        lengths(&all, &mut cuts);
        assert_eq!((cuts[1].switches[0].span.start, cuts[1].switches[0].span.len), (360, 77));
    }

    #[test]
    fn split_screen() {
        let s = |k: &[f64], frames| plan(k, frames, &wish(Play::Split)).and_then(|c| c.split);
        let c = s(&[360.0, 446.25, 540.0], 780).unwrap();
        assert_eq!((c.enter, c.leave), ((96, 45), (674, 45)));
        assert_eq!(c.turns.iter().map(|t| (t.at, t.len, t.by)).collect::<Vec<_>>(), [(360, 52, 180.0), (447, 52, 180.0), (540, 52, 180.0)]);
        // two with one shot
        let c = s(&[360.0, 361.0], 570).unwrap();
        assert_eq!(c.turns.iter().map(|t| (t.at, t.by)).collect::<Vec<_>>(), [(360, 180.0)]);
        // an early kill, and a death soon after the last one
        assert_eq!(s(&[80.0], 300).unwrap().enter, (23, 45));
        let c = s(&[360.0, 500.0], 600).unwrap();
        assert!(c.leave.0 >= c.turns[1].at + c.turns[1].len && c.leave.0 + c.leave.1 < 600, "{c:?}");
        assert_eq!(s(&[20.0], 70), None);
    }
}
