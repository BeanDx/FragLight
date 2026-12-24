//! Synced lyrics that fit the sound. The timings of a record belong to a certain release of the song, so the
//! record is taken by the length of the audio, and of several fitting ones the one the others agree with.
use super::catalog::{self, Rec};
use super::{Fail, Track};

/// Lengths further apart than this are different releases: the words would run off
pub const NEAR: f64 = 2.5;

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub at: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub id: i64,
    /// length of the audio minus the length the timings were made for
    pub gap: f64,
    /// records of about this length, and how far the timings of this one are from the middle of theirs (median, s)
    pub votes: usize,
    pub spread: f64,
}

impl Lyrics {
    /// The line sung at this second
    pub fn at(&self, t: f64) -> Option<usize> {
        self.lines.partition_point(|l| l.at <= t + 0.05).checked_sub(1)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    Yes(Lyrics),
    /// there are synced lyrics, but for a release of another length (seconds)
    Other(f64),
    No,
}

/// "[01:02.34] text", several times in front of one text, "[offset:+120]" in milliseconds
pub fn parse(lrc: &str) -> Vec<Line> {
    let time = |s: &str| -> Option<f64> {
        let (m, s) = s.split_once(':')?;
        Some(m.trim().parse::<u32>().ok()? as f64 * 60.0 + s.trim().replace([':', ','], ".").parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)?)
    };
    let mut shift = 0.0;
    let mut out = Vec::new();
    for line in lrc.lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while let Some((tag, tail)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            if let Some(t) = time(tag) {
                times.push(t);
            } else if let Some(ms) = tag.strip_prefix("offset:").and_then(|v| v.trim().parse::<f64>().ok()) {
                shift = ms / 1000.0;
            } else if times.is_empty() && !tag.contains(':') {
                // "[Chorus]" with no time
                break;
            }
            rest = tail.trim_start();
        }
        // word timings inside the line: "<00:12.30> word"
        let mut text = String::new();
        let mut skip = false;
        for c in rest.chars() {
            match c {
                '<' => skip = true,
                '>' if skip => skip = false,
                _ if !skip => text.push(c),
                _ => {}
            }
        }
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        out.extend(times.into_iter().map(|at| Line { at, text: text.clone() }));
    }
    for l in &mut out {
        l.at = (l.at - shift).max(0.0);
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    out
}

/// Median of the time differences of lines both have; None when they hardly have any in common
fn apart(a: &[Line], b: &[Line]) -> Option<f64> {
    let key = |s: &str| catalog::words(s).join(" ");
    let kb: Vec<String> = b.iter().map(|l| key(&l.text)).collect();
    let mut d: Vec<f64> = Vec::new();
    for l in a.iter().filter(|l| !l.text.is_empty()) {
        let k = key(&l.text);
        // a chorus comes several times, the same one is the nearest
        if let Some(x) = b.iter().zip(&kb).filter(|(_, kb)| **kb == k).map(|(m, _)| l.at - m.at).min_by(|x, y| x.abs().total_cmp(&y.abs())) {
            d.push(x);
        }
    }
    if d.len() < 4 {
        return None;
    }
    d.sort_by(f64::total_cmp);
    Some(d[d.len() / 2])
}

/// The best of the records for a sound of this length
pub fn choose(recs: &[Rec], secs: f64) -> Found {
    let all: Vec<(&Rec, f64)> = recs.iter().filter_map(|r| Some((r, r.duration.filter(|d| *d > 0.0)?))).filter(|(r, _)| r.synced_lyrics.as_ref().is_some_and(|s| s.contains('['))).collect();
    let near: Vec<(&Rec, f64, Vec<Line>)> = all
        .iter()
        .filter(|(_, d)| (d - secs).abs() <= NEAR)
        .map(|(r, d)| (*r, *d, parse(r.synced_lyrics.as_deref().unwrap_or_default())))
        // the last words after the end of the sound: the length in the record isn't true
        .filter(|(_, _, l)| l.iter().filter(|x| !x.text.is_empty()).count() >= 2 && l.iter().rfind(|x| !x.text.is_empty()).is_some_and(|x| x.at < secs + 0.5))
        .collect();
    if near.is_empty() {
        return all.iter().map(|x| x.1).min_by(|a, b| (a - secs).abs().total_cmp(&(b - secs).abs())).map_or(Found::No, Found::Other);
    }
    let best = near
        .iter()
        .enumerate()
        .map(|(i, (r, d, lines))| {
            let mut off: Vec<f64> = near.iter().enumerate().filter(|(j, _)| *j != i).filter_map(|(_, o)| apart(lines, &o.2)).collect();
            off.sort_by(f64::total_cmp);
            let mid = off.get(off.len() / 2).copied().unwrap_or(0.0);
            // agreeing with the others matters most, then the length; one nobody agrees with loses to one that has company
            let alone = if off.is_empty() && near.len() > 2 { 0.7 } else { 0.0 };
            (mid.abs() + (d - secs).abs() * 0.3 + alone, r, d, lines, off.len() + 1, mid)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    match best {
        Some((_, r, d, lines, votes, mid)) => Found::Yes(Lyrics { lines: lines.clone(), id: r.id, gap: secs - d, votes, spread: mid.abs() }),
        None => Found::No,
    }
}

/// Lyrics of the track for a sound of this length
pub fn find(track: &Track, secs: f64, alive: &dyn Fn() -> bool) -> Result<Found, Fail> {
    let mut recs: Vec<Rec> = Vec::new();
    let mut err = None;
    // everything under this author and title: usually the search has it all, but not for every length
    match catalog::versions(&track.artist, &track.title, alive) {
        Ok(r) => recs.extend(r),
        Err(Fail::Stopped) => return Err(Fail::Stopped),
        Err(e) => err = Some(e),
    }
    let mut best = choose(&recs, secs);
    if !matches!(best, Found::Yes(_)) {
        // the ones the search has shown
        let more: Vec<i64> = track.versions.iter().filter(|v| v.synced && (v.secs - secs).abs() <= NEAR && !recs.iter().any(|r| r.id == v.id)).map(|v| v.id).take(3).collect();
        for id in more {
            match catalog::record(id, alive) {
                Ok(r) => recs.push(r),
                Err(Fail::Stopped) => return Err(Fail::Stopped),
                Err(e) => err = Some(e),
            }
        }
        best = choose(&recs, secs);
    }
    if !matches!(best, Found::Yes(_)) {
        // names from a video are rarely exact: search by words, but only the same song counts
        let q = format!("{} {}", track.artist, track.title);
        match catalog::search(&q, alive) {
            Ok(l) => {
                let want = catalog::words(&track.title);
                for t in l.iter().take(4).filter(|t| { let w = catalog::words(&t.title); want.iter().filter(|x| w.contains(x)).count() * 3 >= want.len() * 2 }) {
                    for v in t.versions.iter().filter(|v| v.synced && (v.secs - secs).abs() <= NEAR).take(2) {
                        if let Ok(r) = catalog::record(v.id, alive) {
                            recs.push(r);
                        }
                    }
                }
                best = choose(&recs, secs);
            }
            Err(Fail::Stopped) => return Err(Fail::Stopped),
            Err(e) => err = Some(e),
        }
    }
    match (best, err) {
        (Found::No, Some(e)) => Err(e),
        (b, _) => Ok(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: i64, d: f64, shift: f64) -> Rec {
        let l: String = (0..12).map(|i| format!("[00:{:05.2}] line number {i}\n", 2.0 + i as f64 * 3.0 + shift)).collect();
        Rec { id, artist_name: "a".into(), track_name: "t".into(), duration: Some(d), synced_lyrics: Some(l) }
    }

    #[test]
    fn reads_lrc() {
        let l = parse("[ar:Someone]\n[offset:+500]\n[00:12.50] One  two\n[01:02.00][00:20.00]Chorus\n[00:30.00] <00:30.10> a <00:30.50> b\n[Verse 2]\n[00:40.00]");
        let got: Vec<(f64, &str)> = l.iter().map(|x| (x.at, x.text.as_str())).collect();
        assert_eq!(got, vec![(12.0, "One two"), (19.5, "Chorus"), (29.5, "a b"), (39.5, ""), (61.5, "Chorus")]);
    }

    #[test]
    fn takes_the_one_others_agree_with() {
        // same length, but the first one is a second late
        let r = [rec(1, 180.0, 1.1), rec(2, 180.4, 0.0), rec(3, 179.8, 0.1), rec(4, 180.0, 0.05), rec(5, 240.0, 0.0)];
        let Found::Yes(l) = choose(&r, 180.2) else { panic!() };
        assert!(l.id != 1 && l.votes == 4 && l.spread < 0.1, "{l:?}");
        assert_eq!(l.at(1.0), None);
        assert_eq!(l.at(5.3), Some(1));
        // another release: no lyrics rather than ones that drift
        assert_eq!(choose(&r, 210.0), Found::Other(180.4));
        assert_eq!(choose(&[], 210.0), Found::No);
    }
}
