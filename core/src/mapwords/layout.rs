// Which words stand together, when they appear and which ones go over the whole screen on a kill
use crate::music::words::{Word, letters};

/// A continuous piece of the video: one camera, no jumps
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    /// parts of the recording in a row: from, to, speed, second of the song at the start
    pub parts: Vec<(f64, f64, f64, f64)>,
    /// the player's own eyes in the clip itself: the only place where a kill gets a word
    pub main: bool,
}

impl Shot {
    pub fn from(&self) -> f64 {
        self.parts.first().map_or(0.0, |p| p.3)
    }

    pub fn to(&self) -> f64 {
        self.parts.last().map_or(0.0, |p| p.3 + (p.1 - p.0) / p.2)
    }

    /// Second of the recording at a second of the song
    pub fn rec(&self, song: f64) -> f64 {
        let i = self.parts.iter().rposition(|p| p.3 <= song).unwrap_or(0);
        self.parts.get(i).map_or(0.0, |p| (p.0 + (song - p.3) * p.2).clamp(p.0, p.1))
    }
}

/// Output segments of a clip as shots. `edges`: seconds of the recording where the picture jumps, `main_to`: where
/// the clip itself ends, `start`: second of the song at the start of the clip
pub fn shots(segs: &[(f64, Option<f64>, f64)], edges: &[f64], main_to: f64, rec_len: f64, start: f64) -> Vec<Shot> {
    let mut out: Vec<Shot> = Vec::new();
    let mut song = start;
    for &(a, b, speed) in segs {
        let b = b.unwrap_or(rec_len).min(rec_len);
        let mut cuts: Vec<f64> = edges.iter().copied().filter(|e| *e > a + 1e-6 && *e < b - 1e-6).collect();
        cuts.sort_by(f64::total_cmp);
        cuts.push(b);
        let mut from = a;
        for to in cuts {
            if to - from < 1e-6 {
                continue;
            }
            let part = (from, to, speed, song);
            // the same camera goes on when the recording does
            match out.last_mut() {
                Some(s) if s.parts.last().is_some_and(|p| (p.1 - from).abs() < 1e-3) && !edges.iter().any(|e| (e - from).abs() < 1e-3) => s.parts.push(part),
                _ => out.push(Shot { parts: vec![part], main: to <= main_to + 1e-3 }),
            }
            song += (to - from) / speed;
            from = to;
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub text: String,
    /// second of the song every character appears at
    pub at: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub rows: Vec<Row>,
    pub shot: usize,
    pub from: f64,
    /// the last letter is there
    pub full: f64,
    pub till: f64,
}

/// The word over the whole screen
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub row: Row,
    pub from: f64,
    pub kill: f64,
}

/// How long the word of a kill stays after it
pub const HIT: f64 = 0.62;
/// Words stay for a while after the last one is sung
const STAY: f64 = 1.1;
const ROWS: usize = 3;

fn count(s: &str) -> usize {
    s.chars().filter(|c| c.is_alphanumeric()).count()
}

/// A word as it goes on the wall: capitals, punctuation only where it is heard
fn shown(w: &Word) -> Row {
    let at = letters(w);
    let all: Vec<char> = w.text.chars().collect();
    let first = all.iter().position(|c| c.is_alphanumeric()).unwrap_or(0);
    let last = all.iter().rposition(|c| c.is_alphanumeric()).unwrap_or(0);
    let mut row = Row { text: String::new(), at: vec![] };
    for (i, c) in all.iter().enumerate() {
        if (first..=last).contains(&i) || (i > last && matches!(c, '!' | '?')) {
            for u in c.to_uppercase() {
                row.text.push(u);
                row.at.push(at[i]);
            }
        }
    }
    row
}

fn join(words: &[Row]) -> Row {
    let mut out = words[0].clone();
    for w in &words[1..] {
        out.text.push(' ');
        out.at.push(w.at[0]);
        out.text.push_str(&w.text);
        out.at.extend_from_slice(&w.at);
    }
    out
}

/// Rows of about the same length and a block that isn't too tall: every row is stretched to one width
fn rows(words: &[Row]) -> Vec<Row> {
    let n = words.len();
    let mut best = (f64::MAX, vec![join(words)]);
    for cut in 0..1u32 << (n - 1) {
        if cut.count_ones() as usize >= ROWS {
            continue;
        }
        let (mut r, mut a) = (Vec::new(), 0);
        for i in 0..n {
            if i + 1 == n || cut >> i & 1 == 1 {
                r.push(join(&words[a..=i]));
                a = i + 1;
            }
        }
        let l: Vec<f64> = r.iter().map(|r| (r.text.chars().count() as f64).max(1.0)).collect();
        let mean = l.iter().map(|l| l.ln()).sum::<f64>() / l.len() as f64;
        let uneven = l.iter().map(|l| (l.ln() - mean).powi(2)).sum::<f64>();
        // a letter is about 1.9 times taller than wide
        let wide = 1.0 / l.iter().map(|l| 1.9 / l).sum::<f64>();
        let cost = uneven * 1.6 + (wide / 1.9).ln().powi(2) * 0.5;
        if cost < best.0 {
            best = (cost, r);
        }
    }
    best.1
}

/// Splits the words sung during the clip. `kills`: seconds of the song
pub fn split(words: &[Word], shots: &[Shot], kills: &[f64]) -> (Vec<Group>, Vec<Hit>) {
    let shot_at = |t: f64| shots.iter().position(|s| t >= s.from() - 0.05 && t < s.to() - 0.15);
    let mut taken = vec![false; words.len()];
    let mut hits: Vec<Hit> = Vec::new();
    for &kill in kills {
        let Some(shot) = shots.iter().position(|s| s.main && kill >= s.from() && kill < s.to()) else { continue };
        if hits.last().is_some_and(|h| kill - h.kill < HIT + 0.35) {
            continue;
        }
        let after = hits.last().map_or(f64::MIN, |h| h.kill + HIT);
        let fits = |i: usize| !taken[i] && words[i].from >= after && shot_at(words[i].from) == Some(shot);
        let Some(last) = (0..words.len()).filter(|&i| fits(i) && (kill - 0.6..=kill + 0.12).contains(&words[i].from)).max_by(|&a, &b| words[a].from.total_cmp(&words[b].from)) else { continue };
        let (mut a, mut b) = (last, last);
        // a short word takes its neighbours along
        while (a..=b).map(|i| count(&words[i].text)).sum::<usize>() < 4 {
            if a > 0 && fits(a - 1) && words[a].from - words[a - 1].to < 0.3 && kill - words[a - 1].from < 0.9 && words[a - 1].line == words[a].line {
                a -= 1;
            } else if b + 1 < words.len() && fits(b + 1) && words[b + 1].from - kill < 0.3 && words[b + 1].line == words[b].line {
                b += 1;
            } else {
                break;
            }
        }
        // "not in" goes with "myself"
        while a > 0 && fits(a - 1) && count(&words[a - 1].text) <= 3 && words[a - 1].line == words[a].line && words[a].from - words[a - 1].from < 0.45
            && (a - 1..=b).map(|i| count(&words[i].text)).sum::<usize>() <= 12
        {
            a -= 1;
        }
        if (a..=b).map(|i| count(&words[i].text)).sum::<usize>() < 3 {
            continue;
        }
        let row = join(&words[a..=b].iter().map(shown).collect::<Vec<_>>());
        taken[a..=b].iter_mut().for_each(|t| *t = true);
        hits.push(Hit { from: row.at[0].min(kill - 0.02), row, kill });
    }

    let mut groups = Vec::new();
    let mut now: Vec<(usize, Row)> = Vec::new();
    let mut shot = 0;
    let mut close = |now: &mut Vec<(usize, Row)>, shot: usize| {
        if now.is_empty() {
            return;
        }
        let rows = rows(&now.drain(..).map(|w| w.1).collect::<Vec<_>>());
        let from = rows[0].at[0];
        let full = rows.iter().flat_map(|r| &r.at).fold(from, |a, b| a.max(*b));
        groups.push(Group { rows, shot, from, full, till: (full + STAY).min(shots[shot].to()) });
    };
    for (i, w) in words.iter().enumerate() {
        let here = shot_at(w.from).filter(|_| !taken[i]);
        let row = shown(w);
        let letters: usize = now.iter().map(|n| count(&n.1.text)).sum();
        if let Some((p, first)) = now.last().map(|n| (&words[n.0], now[0].1.at[0])) {
            let long = w.from - first;
            let new_line = p.line != w.line && (long > 0.6 || letters > 8);
            if here != Some(shot) || w.from - p.to > 0.35 || w.from - p.from > 1.2 || new_line || long > 2.0 || letters + count(&w.text) > 24 || now.len() >= 6 {
                close(&mut now, shot);
            }
        }
        if let Some(s) = here.filter(|_| !row.text.is_empty()) {
            shot = s;
            now.push((i, row));
        }
    }
    close(&mut now, shot);
    (groups, hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(line: usize, text: &str, from: f64, to: f64) -> Word {
        Word { line, text: text.into(), from, to, syl: vec![from] }
    }

    #[test]
    fn shots_follow_the_camera() {
        // the clip with a cut for an insert that was recorded after a replay
        let segs = [(0.0, Some(4.0), 1.0), (9.0, Some(10.0), 0.4), (5.0, Some(9.0), 1.0)];
        let s = shots(&segs, &[6.0, 8.0, 9.0], 6.0, 10.0, 30.0);
        assert_eq!(s.iter().map(|s| (s.from(), s.main)).collect::<Vec<_>>(), vec![(30.0, true), (34.0, false), (36.5, true), (37.5, false), (39.5, false)]);
        assert!((s[1].rec(35.0) - 9.4).abs() < 1e-9);
        // a change of speed isn't a cut
        assert_eq!(shots(&[(0.0, Some(2.0), 1.0), (2.0, None, 1.02)], &[], 5.0, 5.0, 0.0).len(), 1);
    }

    #[test]
    fn words_stand_together_and_one_hits() {
        let w = [word(0, "you,", 0.5, 0.6), word(0, "never", 0.7, 0.9), word(0, "know", 1.0, 1.3), word(1, "tonight", 2.4, 2.9), word(1, "again!", 3.0, 3.4)];
        let s = shots(&[(0.0, None, 1.0)], &[], 6.0, 6.0, 0.0);
        let (g, h) = split(&w, &s, &[2.6]);
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].row.text.as_str(), h[0].kill), ("TONIGHT", 2.6));
        let text: Vec<String> = g.iter().map(|g| g.rows.iter().map(|r| r.text.clone()).collect::<Vec<_>>().join("/")).collect();
        assert_eq!(text.len(), 2, "{text:?}");
        assert_eq!(text[1], "AGAIN!");
        assert_eq!(text[0].replace('/', " "), "YOU NEVER KNOW");
        assert!(g.iter().flat_map(|g| &g.rows).all(|r| r.at.len() == r.text.chars().count()));
        // nobody sings at the kill
        assert!(split(&w, &s, &[5.0]).1.is_empty());
    }
}
