//! Songs the user already has: Music, Downloads and Desktop are read once and remembered in library.json,
//! then a track is looked up there by its name and length. Comparing names (normalize, variant_words) is
//! here too, the YouTube search uses the same rules.
//! Words of other alphabets are written as escapes with their meaning next to them.
use super::catalog::latin;
use super::{Audio, From, Track, dir};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

const FORMATS: [&str; 8] = ["mp3", "m4a", "aac", "flac", "wav", "ogg", "opus", "wma"];
/// Anything smaller is a sound effect or a sample, a song of a minute is already bigger
const MIN_SIZE: u64 = 300 * 1024;
const MAX_DEPTH: usize = 6;
/// Files and folders looked at, so that a huge Downloads can't hold the search up
const MAX_SEEN: usize = 60_000;
const MAX_SONGS: usize = 5_000;
/// How far the length may be off: the lyrics are timed to one exact recording
const MAX_GAP: f64 = 2.5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Entry {
    pub path: PathBuf,
    /// 0 when ffmpeg can't read the file; kept in the cache so it isn't tried every time
    pub secs: f64,
    pub artist: String,
    pub title: String,
    pub size: u64,
    /// ms since 1970
    pub modified: u64,
}

// ---------- folders ----------

/// Where Windows keeps the folder now: people move Music to another disk or into OneDrive
#[cfg(windows)]
fn known(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(p: *const core::ffi::c_void);
    }
    unsafe {
        let mut p: *mut u16 = std::ptr::null_mut();
        let hr = windows_sys::Win32::UI::Shell::SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut p);
        let path = (hr >= 0 && !p.is_null()).then(|| {
            let len = (0..).take_while(|i| *p.add(*i) != 0).count();
            PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, len)))
        });
        CoTaskMemFree(p.cast());
        path
    }
}

pub fn folders() -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Downloads, FOLDERID_Music};
        all.extend([&FOLDERID_Music, &FOLDERID_Downloads, &FOLDERID_Desktop].into_iter().filter_map(known));
    }
    for var in ["USERPROFILE", "OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        let Some(base) = std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from) else { continue };
        // OneDrive names its folders in the Windows language: "Music", "Downloads", "Desktop" in Russian
        for name in ["Music", "Downloads", "Desktop", "\u{41c}\u{443}\u{437}\u{44b}\u{43a}\u{430}", "\u{417}\u{430}\u{433}\u{440}\u{443}\u{437}\u{43a}\u{438}", "\u{420}\u{430}\u{431}\u{43e}\u{447}\u{438}\u{439} \u{441}\u{442}\u{43e}\u{43b}"] {
            all.push(base.join(name));
        }
    }
    roots(all)
}

fn lower(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn under(p: &str, root: &str) -> bool {
    p == root || p.strip_prefix(root).is_some_and(|r| r.starts_with('\\'))
}

/// Existing folders without repeats and without those inside another one
fn roots(all: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in all.into_iter().filter(|p| p.is_dir()) {
        let l = lower(&p);
        if out.iter().any(|o| under(&l, &lower(o))) { continue; }
        out.retain(|o| !under(&lower(o), &l));
        out.push(p);
    }
    out
}

fn skip_dir(name: &str) -> bool {
    const NOT_MUSIC: [&str; 9] = ["node_modules", "appdata", "target", "venv", "site-packages", "__pycache__", "steamapps", "system volume information", "windows"];
    name.starts_with('.') || name.starts_with('$') || NOT_MUSIC.contains(&name.to_lowercase().as_str())
}

/// Hidden and system files, and those that are only in the cloud: opening one would download it
#[cfg(windows)]
fn out_of_reach(m: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    let a = m.file_attributes();
    if m.is_dir() { a & (HIDDEN | SYSTEM) != 0 } else { a & (HIDDEN | SYSTEM | OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0 }
}
#[cfg(not(windows))]
fn out_of_reach(_: &fs::Metadata) -> bool { false }

/// Songs below the folders: path, size, time of change. Level by level, so that the limit cuts off the deepest ones
fn walk(folders: &[PathBuf], stop: &AtomicBool) -> Vec<(PathBuf, u64, u64)> {
    let mut out = Vec::new();
    let mut seen = 0;
    let mut level: Vec<PathBuf> = folders.to_vec();
    for _ in 0..=MAX_DEPTH {
        let mut next = Vec::new();
        for d in &level {
            for e in fs::read_dir(d).into_iter().flatten().flatten() {
                seen += 1;
                if stop.load(Ordering::Relaxed) || seen > MAX_SEEN || out.len() >= MAX_SONGS { return out; }
                let Ok(kind) = e.file_type() else { continue };
                let name = e.file_name().to_string_lossy().into_owned();
                if kind.is_symlink() { continue; }
                if kind.is_dir() {
                    if !skip_dir(&name) && !e.metadata().is_ok_and(|m| out_of_reach(&m)) { next.push(e.path()); }
                    continue;
                }
                let song = name.rsplit_once('.').is_some_and(|(_, x)| FORMATS.contains(&x.to_lowercase().as_str()));
                // the cache is JSON, a name that isn't valid text can't be kept there
                if !song || e.path().to_str().is_none() { continue; }
                let Ok(m) = e.metadata() else { continue };
                if m.len() < MIN_SIZE || out_of_reach(&m) { continue; }
                let at = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
                out.push((e.path(), m.len(), at));
            }
        }
        if next.is_empty() { break; }
        level = next;
    }
    out
}

// ---------- index ----------

/// Writes next to the file and renames, so that a crash or a full disk never leaves half of it
pub(super) fn save_json<T: Serialize>(path: &Path, v: &T) -> std::io::Result<()> {
    static N: AtomicUsize = AtomicUsize::new(0);
    if let Some(d) = path.parent() { fs::create_dir_all(d)?; }
    let tmp = path.with_extension(format!("{}-{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let done = serde_json::to_vec(v).map_err(std::io::Error::other).and_then(|b| fs::write(&tmp, b)).and_then(|_| fs::rename(&tmp, path));
    if done.is_err() { let _ = fs::remove_file(&tmp); }
    done
}

/// All songs in the user's folders and in extra ones. Slow only for files that are new or changed since the last time
pub fn index(ff: &Path, extra: &[PathBuf], stop: &AtomicBool) -> Vec<Entry> {
    let mut all = folders();
    all.extend(extra.iter().cloned());
    index_in(ff, &roots(all), &dir().join("library.json"), stop)
}

fn index_in(ff: &Path, folders: &[PathBuf], cache: &Path, stop: &AtomicBool) -> Vec<Entry> {
    let old: Vec<Entry> = fs::read(cache).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut known: HashMap<PathBuf, Entry> = old.iter().cloned().map(|e| (e.path.clone(), e)).collect();
    let files = walk(folders, stop);
    let mut out = Vec::new();
    let mut new = Vec::new();
    for (path, size, modified) in files {
        match known.remove(&path) {
            Some(e) if e.size == size && e.modified == modified => out.push(e),
            _ => new.push(Entry { path, size, modified, ..Default::default() }),
        }
    }
    // the song was probably downloaded recently; if the user stops halfway, those are already remembered
    new.sort_by_key(|e| std::cmp::Reverse(e.modified));
    let read = read_all(ff, new, stop);
    let changed = !read.is_empty();
    out.extend(read);
    // what is left: files that are gone, and files in extra folders that weren't asked for this time
    let stopped = stop.load(Ordering::Relaxed);
    let inside: Vec<String> = folders.iter().map(|f| lower(f)).collect();
    let mut keep = out.clone();
    keep.extend(known.into_values().filter(|e| {
        let l = lower(&e.path);
        stopped || (!inside.iter().any(|r| under(&l, r)) && e.path.exists())
    }));
    if changed || keep.len() != old.len() { let _ = save_json(cache, &keep); }
    out.retain(|e| e.secs > 0.0);
    out
}

/// Starting ffmpeg takes 50-100 ms, so several at once
fn read_all(ff: &Path, new: Vec<Entry>, stop: &AtomicBool) -> Vec<Entry> {
    let at = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8).min(new.len());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let Some(e) = new.get(at.fetch_add(1, Ordering::Relaxed)) else { break };
                    let Some(t) = tags(ff, &e.path) else { break };
                    let e = Entry { secs: t.secs, artist: t.artist, title: t.title, ..e.clone() };
                    done.lock().unwrap_or_else(|e| e.into_inner()).push(e);
                }
            });
        }
    });
    done.into_inner().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Tags {
    pub secs: f64,
    pub artist: String,
    pub title: String,
}

/// None when ffmpeg itself doesn't start; a file it can't read has a length of 0
pub(super) fn tags(ff: &Path, path: &Path) -> Option<Tags> {
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-i"]).arg(path);
    crate::util::no_window(&mut cmd);
    Some(parse_tags(&String::from_utf8_lossy(&cmd.output().ok()?.stderr)))
}

fn parse_tags(text: &str) -> Tags {
    let mut t = Tags::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let (k, v) = (k.trim().to_lowercase(), v.trim());
        // ogg and opus keep their tags in the stream, so lines after the length count too; the first one wins
        match k.as_str() {
            "title" if t.title.is_empty() => t.title = fix_cp1251(v),
            "artist" if t.artist.is_empty() => t.artist = fix_cp1251(v),
            "duration" if t.secs == 0.0 => {
                let p: Vec<f64> = v.split(',').next().unwrap_or("").split(':').filter_map(|x| x.trim().parse().ok()).collect();
                if let [h, m, s] = p[..] { t.secs = h * 3600.0 + m * 60.0 + s; }
            }
            _ => {}
        }
    }
    t
}

/// Some uploads hold nothing but silence, though they are as long as the song
pub(super) fn silent(ff: &Path, path: &Path) -> bool {
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-nostdin", "-i"]).arg(path).args(["-vn", "-af", "volumedetect", "-f", "null", "-"]);
    crate::util::no_window(&mut cmd);
    let Ok(out) = cmd.output() else { return false };
    let text = String::from_utf8_lossy(&out.stderr);
    text.lines().filter_map(|l| l.split_once("max_volume:")?.1.trim().strip_suffix("dB")?.trim().parse::<f64>().ok()).next_back().is_some_and(|db| db < -45.0)
}

/// Old Russian mp3s have tags in cp1251, which ffmpeg takes for Latin-1. A real Latin name has a few accents,
/// not nothing but accents.
fn fix_cp1251(s: &str) -> String {
    let letters = s.chars().filter(|c| c.is_alphabetic()).count();
    let high = s.chars().filter(|c| ('\u{c0}'..='\u{ff}').contains(c)).count();
    if high < 3 || high * 3 < letters * 2 || s.chars().any(|c| c > '\u{ff}') { return s.to_string(); }
    s.chars().map(|c| match c as u32 {
        n @ 0xc0..=0xff => char::from_u32(0x410 + n - 0xc0).unwrap_or(c),
        0xa8 => '\u{401}',
        0xb8 => '\u{451}',
        _ => c,
    }).collect()
}

// ---------- names ----------

/// Lower case, letters without accents, one kind of dashes and brackets; the rest of the punctuation stays
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let low: Vec<char> = s.chars().flat_map(char::to_lowercase).collect();
    for (i, &c) in low.iter().enumerate() {
        let letter = |j: Option<usize>| j.and_then(|j| low.get(j)).is_some_and(|c| c.is_alphabetic());
        match c {
            // file names from a Mac have the breve of the short i as a separate character
            '\u{306}' if out.ends_with('\u{438}') => { out.pop(); out.push('\u{439}'); }
            '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{feff}' => {}
            // yo is mostly written as e
            '\u{451}' => out.push('\u{435}'),
            'à'..='å' | 'ā' | 'ă' | 'ą' => out.push('a'),
            'ç' | 'ć' | 'č' => out.push('c'),
            'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => out.push('e'),
            'ì'..='ï' | 'ī' | 'ı' => out.push('i'),
            'ñ' | 'ń' | 'ň' => out.push('n'),
            'ò'..='ö' | 'ø' | 'ō' | 'ő' => out.push('o'),
            'ù'..='ü' | 'ū' | 'ů' | 'ű' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'š' | 'ś' | 'ş' | 'ș' => out.push('s'),
            'ž' | 'ź' | 'ż' => out.push('z'),
            'ł' => out.push('l'),
            'đ' | 'ð' => out.push('d'),
            'ř' => out.push('r'),
            'ť' | 'ț' => out.push('t'),
            'ğ' => out.push('g'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            // don't, rock'n'roll
            '\'' | '\u{2018}' | '\u{2019}' | '\u{2bc}' | '`' | '\u{b4}' => {}
            // A$AP, Ke$ha
            '$' if letter(i.checked_sub(1)) || letter(Some(i + 1)) => out.push('s'),
            // M.I.A., t.A.T.u.
            '.' if letter(i.checked_sub(1)) && !i.checked_sub(2).is_some_and(|j| low[j].is_alphanumeric()) => {}
            '&' => out.push_str(" and "),
            '\u{2010}'..='\u{2015}' | '\u{2212}' => out.push('-'),
            '[' | '{' | '\u{3010}' | '\u{300c}' | '\u{ff08}' => out.push('('),
            ']' | '}' | '\u{3011}' | '\u{300d}' | '\u{ff09}' => out.push(')'),
            _ => out.push(c),
        }
    }
    out
}

fn split_words(folded: &str) -> Vec<String> {
    folded.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// Every word of a name, nothing dropped
pub(super) fn all_words(s: &str) -> Vec<String> {
    split_words(&fold(s))
}

/// Pieces of a name: (in brackets, text). Outside brackets " - " splits it too.
fn pieces(folded: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0;
    let mut flush = |inside: bool, cur: &mut String| {
        let s = std::mem::take(cur);
        if inside { out.push((true, s)); } else { out.extend(s.split(" - ").map(|p| (false, p.to_string()))); }
    };
    for c in folded.chars() {
        match c {
            '(' => { if depth == 0 { flush(false, &mut cur); } else { cur.push(' '); } depth += 1; }
            ')' if depth > 0 => { depth -= 1; if depth == 0 { flush(true, &mut cur); } else { cur.push(' '); } }
            _ => cur.push(c),
        }
    }
    flush(depth > 0, &mut cur);
    out.retain(|(_, s)| s.chars().any(char::is_alphanumeric));
    out
}

/// A pattern of words: '*' at the end of a word means any ending, '#' is any number
fn starts(words: &[String], pattern: &str) -> Option<usize> {
    let mut n = 0;
    for p in pattern.split(' ') {
        let w = words.get(n)?;
        let ok = match p.strip_suffix('*') {
            Some(head) => w.starts_with(head),
            None if p == "#" => w.chars().all(|c| c.is_ascii_digit()),
            None => w == p,
        };
        if !ok { return None; }
        n += 1;
    }
    Some(n)
}

/// Brackets with one of these say nothing about which song it is
const NOISE: [&str; 34] = [
    "official*", "video*", "audio", "lyric*", "visuali*", "prod", "feat", "ft", "featuring", "hd", "hq", "uhd", "4k", "8k", "1080p", "720p",
    "remaster*", "explicit", "clean", "mv", "m v", "clip", "color coded", "ost", "soundtrack", "with", "uncensored",
    // Russian: official, clip, video, audio, premiere, lyrics
    "\u{43e}\u{444}\u{438}\u{446}\u{438}\u{430}\u{43b}\u{44c}\u{43d}*", "\u{43a}\u{43b}\u{438}\u{43f}*", "\u{432}\u{438}\u{434}\u{435}\u{43e}*", "\u{430}\u{443}\u{434}\u{438}\u{43e}", "\u{43f}\u{440}\u{435}\u{43c}\u{44c}\u{435}\u{440}\u{430}", "\u{442}\u{435}\u{43a}\u{441}\u{442}*", "\u{441}\u{43b}\u{43e}\u{432}\u{430}",
];

fn is_noise(text: &str) -> bool {
    let words = split_words(text);
    if (0..words.len()).any(|i| NOISE.iter().any(|p| starts(&words[i..], p).is_some())) { return true; }
    // a year, or the site the file is from: [muzjoy.net]
    let t = text.trim();
    let year = words.len() == 1 && t.len() == 4 && t.chars().all(|c| c.is_ascii_digit());
    let site = !t.contains(' ') && t.rsplit_once('.').is_some_and(|(a, b)| !a.is_empty() && (2..=5).contains(&b.chars().count()) && b.chars().all(char::is_alphabetic));
    year || site
}

/// Guests and producers go up to the end of the piece
fn cut_guests(mut words: Vec<String>) -> Vec<String> {
    // the last one is a Russian "with the participation of"
    const GUESTS: [&str; 5] = ["feat", "ft", "featuring", "prod", "\u{43f}\u{440}\u{438} \u{443}\u{447}*"];
    if let Some(i) = (1..words.len()).find(|&i| GUESTS.iter().any(|p| starts(&words[i..], p).is_some())) { words.truncate(i); }
    words
}

fn cut_tail(mut words: Vec<String>) -> Vec<String> {
    const TAILS: [&str; 16] = [
        "official music video", "official lyric video", "official lyrics video", "official video", "official audio", "official visualizer", "official",
        "lyric video", "lyrics video", "music video", "with lyrics", "lyrics", "hd", "hq", "4k",
        // Russian "official clip"
        "\u{43e}\u{444}\u{438}\u{446}\u{438}\u{430}\u{43b}\u{44c}\u{43d}\u{44b}\u{439} \u{43a}\u{43b}\u{438}\u{43f}",
    ];
    while let Some(n) = TAILS.iter().map(|t| t.split(' ').count()).zip(TAILS).filter(|(n, t)| words.len() > *n && starts(&words[words.len() - n..], t).is_some()).map(|(n, _)| n).max() {
        words.truncate(words.len() - n);
    }
    words
}

/// A name for comparing: lower case words without punctuation, guests, producers and "(Official Video)"
pub fn normalize(s: &str) -> String {
    let f = fold(s);
    let kept: Vec<String> = pieces(&f).into_iter().filter(|(inside, t)| !inside || !is_noise(t)).flat_map(|(_, t)| cut_guests(split_words(&t))).collect();
    let words = cut_tail(kept);
    // nothing but noise: a song may really be called "Video"
    if words.is_empty() { split_words(&f).join(" ") } else { words.join(" ") }
}

/// What makes it another recording of the song. The words of the second list are also ordinary ones ("Live Forever",
/// "Cover Me"), so they count only in brackets or at the end of the name.
const VARIANTS: [(&str, &[&str], &[&str]); 18] = [
    // Russian: slowed
    ("slowed", &["slowed", "slow version", "slowed*", "\u{437}\u{430}\u{43c}\u{435}\u{434}\u{43b}*"], &["slow"]),
    // Russian: sped up
    ("sped up", &["sped up", "speed up", "spedup", "speedup", "speeded up", "\u{443}\u{441}\u{43a}\u{43e}\u{440}\u{435}\u{43d}*", "\u{441}\u{43f}\u{438}\u{434} \u{430}\u{43f}"], &["fast", "fast version"]),
    ("nightcore", &["nightcore", "daycore", "\u{43d}\u{430}\u{439}\u{442}\u{43a}\u{43e}\u{440}*"], &[]),
    ("remix", &["remix*", "rmx", "bootleg", "phonk version", "techno version", "\u{440}\u{435}\u{43c}\u{438}\u{43a}\u{441}*"], &["flip", "edit audio", "vip", "vip mix"]),
    ("mashup", &["mashup", "mash up", "\u{43c}\u{44d}\u{448}\u{430}\u{43f}*", "\u{43c}\u{435}\u{448}\u{430}\u{43f}*"], &[]),
    // Russian: live, concert, live sound, performed live
    ("live", &["live at", "live from", "live version", "live session*", "live performance", "live concert", "live video", "concert version", "\u{432}\u{436}\u{438}\u{432}\u{443}\u{44e}", "\u{43a}\u{43e}\u{43d}\u{446}\u{435}\u{440}\u{442}*", "\u{436}\u{438}\u{432}\u{43e}\u{439} \u{437}\u{432}\u{443}\u{43a}", "\u{436}\u{438}\u{432}\u{43e}\u{435} \u{438}\u{441}\u{43f}\u{43e}\u{43b}\u{43d}\u{435}\u{43d}\u{438}\u{435}", "\u{43b}\u{430}\u{439}\u{432}"], &["live", "concert", "in concert", "unplugged", "mtv unplugged"]),
    // Russian: cover, on the piano, on the guitar
    ("cover", &["cover by", "cover version", "piano version", "piano cover", "guitar cover", "drum cover", "piano tutorial", "guitar tutorial", "guitar lesson", "orchestral version", "rock version", "metal version", "jazz version", "soul version", "lofi version", "\u{43a}\u{430}\u{432}\u{435}\u{440}*", "\u{43d}\u{430} \u{43f}\u{438}\u{430}\u{43d}\u{438}\u{43d}\u{43e}", "\u{43d}\u{430} \u{433}\u{438}\u{442}\u{430}\u{440}\u{435}", "\u{43f}\u{43e}\u{434} \u{433}\u{438}\u{442}\u{430}\u{440}\u{443}"], &["cover", "covered", "piano", "orchestral", "tutorial"]),
    // Russian: instrumental, backing track ("minus")
    ("instrumental", &["instrumental*", "\u{438}\u{43d}\u{441}\u{442}\u{440}\u{443}\u{43c}\u{435}\u{43d}\u{442}\u{430}\u{43b}*", "\u{43c}\u{438}\u{43d}\u{443}\u{441}\u{43e}\u{432}\u{43a}*"], &["beat", "\u{43c}\u{438}\u{43d}\u{443}\u{441}"]),
    ("acoustic", &["acoustic version", "acoustic session", "\u{430}\u{43a}\u{443}\u{441}\u{442}\u{438}\u{447}\u{435}\u{441}\u{43a}*"], &["acoustic", "\u{430}\u{43a}\u{443}\u{441}\u{442}\u{438}\u{43a}\u{430}"]),
    ("8d", &["8d", "9d", "16d", "8\u{434}"], &[]),
    ("karaoke", &["karaoke", "\u{43a}\u{430}\u{440}\u{430}\u{43e}\u{43a}\u{435}"], &[]),
    ("reverb", &["reverb", "\u{440}\u{435}\u{432}\u{435}\u{440}\u{431}*", "in another room", "empty arena"], &[]),
    // Russian: bass boost, with bass
    ("bass boosted", &["bass boost*", "bassboost*", "\u{431}\u{430}\u{441}\u{441} \u{431}\u{443}\u{441}\u{442}*", "\u{431}\u{430}\u{441} \u{431}\u{443}\u{441}\u{442}*", "\u{441} \u{431}\u{430}\u{441}\u{430}\u{43c}\u{438}"], &[]),
    ("reaction", &["reaction to", "reacts to", "first time hearing", "\u{440}\u{435}\u{430}\u{43a}\u{446}\u{438}\u{44f} \u{43d}\u{430}"], &["reaction", "\u{440}\u{435}\u{430}\u{43a}\u{446}\u{438}\u{44f}"]),
    // Russian: hour
    ("hour", &["# hour*", "one hour", "hour loop", "hour version", "# \u{447}\u{430}\u{441}*"], &["loop", "looped", "1h", "10h"]),
    ("extended", &["extended version", "extended mix"], &["extended"]),
    // Russian: demo
    ("demo", &["demo version"], &["demo", "\u{434}\u{435}\u{43c}\u{43e}"]),
    ("new recording", &["taylors version", "re recorded", "rerecorded"], &[]),
];

fn variants(s: &str) -> Vec<(&'static str, Vec<String>)> {
    let parts: Vec<(bool, Vec<String>)> = pieces(&fold(s)).into_iter().map(|(i, t)| (i, split_words(&t))).collect();
    let mut out = Vec::new();
    for (name, anywhere, end) in VARIANTS {
        let mut used = Vec::new();
        for (k, (inside, words)) in parts.iter().enumerate() {
            for i in 0..words.len() {
                let last = |n: usize| i + n == words.len() && (i > 0 || k > 0);
                let hit = anywhere.iter().filter_map(|p| starts(&words[i..], p)).max()
                    .or_else(|| end.iter().filter_map(|p| starts(&words[i..], p)).filter(|n| *inside || last(*n)).max());
                if let Some(n) = hit { used.extend_from_slice(&words[i..i + n]); }
            }
        }
        if !used.is_empty() { out.push((name, used)); }
    }
    out
}

/// Which special versions a name speaks of: "slowed", "sped up", "nightcore", "remix", "live", "cover", "karaoke"...
/// Empty for the original recording.
pub fn variant_words(s: &str) -> Vec<&'static str> {
    variants(s).into_iter().map(|(n, _)| n).collect()
}

/// Which special versions the name of a file or a video speaks of when it's compared with a track. The words that are
/// too ordinary for variant_words count anywhere if the track itself doesn't have them: "Chop Suey! live Armenia".
pub(super) fn kinds_in(name: &str, track: &Track) -> Vec<&'static str> {
    // the last ones are the Russian "reaction" and "watches"
    const PLAIN: [(&str, &str); 12] = [
        ("live", "live"), ("concert", "live"), ("unplugged", "live"), ("cover", "cover"), ("piano", "cover"), ("tutorial", "cover"),
        ("acoustic", "acoustic"), ("reaction", "reaction"), ("extended", "extended"), ("asmr", "cover"),
        ("\u{440}\u{435}\u{430}\u{43a}\u{446}\u{438}\u{44f}", "reaction"), ("\u{441}\u{43c}\u{43e}\u{442}\u{440}\u{438}\u{442}", "reaction"),
    ];
    let mut kinds = variant_words(name);
    let words = all_words(name);
    let own: Vec<String> = all_words(&track.artist).into_iter().chain(all_words(&track.title)).collect();
    for (w, kind) in PLAIN {
        let has = |l: &[String]| l.iter().any(|x| x == w);
        if has(&words) && !has(&own) && !kinds.contains(&kind) { kinds.push(kind); }
    }
    kinds
}

/// Same kind of recording. "Slowed" and "slowed + reverb" are one thing to people who upload them.
pub(super) fn same_kind(a: &[&'static str], b: &[&'static str]) -> bool {
    let set = |v: &[&'static str]| -> HashSet<&'static str> {
        let slow = v.contains(&"slowed");
        v.iter().copied().filter(|x| !(slow && *x == "reverb")).collect()
    };
    set(a) == set(b)
}

/// Is it the same kind of recording as the track: with the artist in front the word "live" at the end of a title
/// may read differently, so both ways of writing count
pub(super) fn kind_fits(track: &Track, kinds: &[&'static str]) -> bool {
    same_kind(kinds, &variant_words(&track.title)) || same_kind(kinds, &variant_words(&format!("{} - {}", track.artist, track.title)))
}

/// Words that have to be there: without articles, "and", and the words of the special version
pub(super) fn core_words(s: &str) -> Vec<String> {
    // the last two are the Russian "and", "version"
    const SMALL: [&str; 6] = ["the", "a", "and", "version", "\u{438}", "\u{432}\u{435}\u{440}\u{441}\u{438}\u{44f}"];
    let all: Vec<String> = normalize(s).split(' ').filter(|w| !w.is_empty()).map(String::from).collect();
    let special: Vec<String> = variants(s).into_iter().flat_map(|(_, w)| w).collect();
    let core: Vec<String> = all.iter().filter(|w| !SMALL.contains(&w.as_str()) && !special.contains(w)).cloned().collect();
    if core.is_empty() { all } else { core }
}

/// The title without anything in brackets
fn bare(s: &str) -> String {
    pieces(&fold(s)).into_iter().filter(|(i, _)| !i).map(|(_, t)| t).collect::<Vec<_>>().join(" - ")
}

/// Russian names are written in either alphabet, so they are compared in Latin letters
fn plain(words: &[String]) -> Vec<String> {
    words.iter().map(|w| latin(w)).collect()
}

fn has_all(text: &[String], words: &[String]) -> bool {
    if words.is_empty() { return false; }
    let (text, words) = (plain(text), plain(words));
    if words.iter().all(|w| text.contains(w)) { return true; }
    // "Blackout" and "Black Out"
    let (t, w) = (text.concat(), words.concat());
    w.chars().count() >= 6 && t.contains(&w)
}

/// Are the words of the title there: 0 for all of them, more when only the part outside brackets is
pub(super) fn title_gap(title: &str, text: &str) -> Option<f64> {
    let text = all_words(text);
    if has_all(&text, &core_words(title)) { return Some(0.0); }
    let short = bare(title);
    (short.chars().any(char::is_alphanumeric) && has_all(&text, &core_words(&short))).then_some(6.0)
}

/// One of the artists is named there. Catalogs write several in one line: "Eminem, Rihanna", "A & B", "A feat. B"
pub(super) fn has_artist(artist: &str, text: &str) -> bool {
    let whole = plain(&all_words(artist)).concat();
    if whole.is_empty() { return true; }
    let words = plain(&all_words(text));
    let joined = words.concat();
    let inside = |w: &str| words.iter().any(|x| x == w) || (w.chars().count() >= 5 && joined.contains(w));
    if inside(&whole) { return true; }
    let mut f = fold(artist);
    for sep in [" and ", " feat. ", " feat ", " ft. ", " ft ", " x ", " vs. ", " vs ", ";", "/", "+", "("] { f = f.replace(sep, ","); }
    f.split(',').map(|s| plain(&split_words(s))).filter(|w| !w.is_empty()).any(|w| w.iter().all(|x| words.contains(x)) || inside(&w.concat()))
}

/// Words of a name that are neither the artist, nor the title, nor the usual "official video"
pub(super) fn extra_words(name: &str, track: &Track) -> usize {
    let (artist, title) = (plain(&all_words(&track.artist)), plain(&all_words(&track.title)));
    let joined = format!("{}{}", artist.concat(), title.concat());
    let known: HashSet<String> = artist.into_iter().chain(title).collect();
    core_words(name).iter().filter(|w| {
        let one = std::slice::from_ref(*w);
        let same = latin(w);
        !known.contains(&same) && !(same.chars().count() >= 4 && joined.contains(&same)) && !NOISE.iter().any(|p| starts(one, p).is_some())
    }).count()
}

/// How far a length is from the closest known one; None when the track has no length at all
pub(super) fn length_gap(track: &Track, secs: f64, synced_only: bool) -> Option<f64> {
    let synced = track.versions.iter().filter(|v| v.synced && v.secs > 0.0).map(|v| v.secs).collect::<Vec<_>>();
    let any = track.versions.iter().map(|v| v.secs).chain([track.secs]).filter(|s| *s > 0.0).collect::<Vec<_>>();
    let near = |l: &[f64]| l.iter().map(|s| (s - secs).abs()).min_by(f64::total_cmp);
    match near(&synced) {
        Some(s) if synced_only => Some(s),
        // a recording the lyrics aren't timed to is a bit worse
        Some(s) => Some(near(&any).map_or(s, |a| s.min(a + 1.0))),
        None => near(&any),
    }
}

// ---------- find ----------

fn stem(e: &Entry) -> String {
    let s = e.path.file_stem().map(|s| s.to_string_lossy().replace('_', " ")).unwrap_or_default();
    // "01 - Song", "01. Song", but not "99 Problems"
    let t = s.trim_start();
    let n = t.chars().take_while(char::is_ascii_digit).count();
    let rest = t[n..].trim_start();
    if (1..=3).contains(&n) && (rest.starts_with(". ") || rest.starts_with("- ") || rest.starts_with(") ")) { rest[2..].trim_start().to_string() } else { s }
}

/// How well a file fits, None when it's another song or another version of it
fn score(e: &Entry, track: &Track) -> Option<f64> {
    let gap = length_gap(track, e.secs, false);
    if gap.is_some_and(|g| g > MAX_GAP) { return None; }
    let file = stem(e);
    // either the tags or the file name may say it
    let mut kinds = kinds_in(&e.title, track);
    for k in kinds_in(&file, track) { if !kinds.contains(&k) { kinds.push(k); } }
    if !kind_fits(track, &kinds) { return None; }
    let tagged = format!("{} - {}", e.artist, e.title);
    let by_name = |text: &str, bonus: f64| -> Option<f64> {
        let t = title_gap(&track.title, text)?;
        let extra = extra_words(text, track);
        if has_artist(&track.artist, text) {
            // with many other words it's probably another song that has these words in its name
            return (extra <= 4).then_some(bonus - t - 4.0 * extra as f64);
        }
        // "Blinding Lights.mp3" without tags: the name and the length have to be exact
        (e.artist.is_empty() && extra == 0 && gap.is_some_and(|g| g <= 1.0)).then_some(bonus - t - 15.0)
    };
    let tags = if e.title.is_empty() { None } else { by_name(&tagged, 40.0) };
    let best = match (tags, by_name(&file, 35.0)) { (Some(a), Some(b)) => a.max(b), (a, b) => a.or(b)? };
    let lossless = e.path.extension().is_some_and(|x| x.eq_ignore_ascii_case("flac") || x.eq_ignore_ascii_case("wav"));
    Some(best - 5.0 * gap.unwrap_or(0.0) + if lossless { 1.0 } else { 0.0 })
}

pub fn find(list: &[Entry], track: &Track) -> Option<Audio> {
    if core_words(&track.title).is_empty() { return None; }
    let best = list.iter().filter_map(|e| Some((score(e, track)?, e))).filter(|(_, e)| e.path.exists())
        .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.size.cmp(&b.1.size)))?.1;
    let name = best.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Some(Audio { path: best.path.clone(), secs: best.secs, from: From::Pc, name })
}

#[cfg(test)]
mod tests {
    use super::super::Version;
    use super::*;

    fn track(artist: &str, title: &str, secs: &[f64]) -> Track {
        Track {
            artist: artist.into(), title: title.into(), secs: secs.first().copied().unwrap_or(0.0), synced: true,
            versions: secs.iter().map(|s| Version { id: 1, secs: *s, synced: true }).collect(), ..Default::default()
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fl_library_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn names() {
        assert_eq!(normalize("Blinding Lights (Official Video)"), "blinding lights");
        assert_eq!(normalize("HUMBLE. [prod. Mike WiLL Made-It]"), "humble");
        assert_eq!(normalize("Lose Yourself feat. Somebody"), "lose yourself");
        assert_eq!(normalize("Artist ft. Guest - Song Title Official Music Video"), "artist song title");
        assert_eq!(normalize("Beyoncé – Déjà Vu (feat. Jay-Z)"), "beyonce deja vu");
        assert_eq!(normalize("Don\u{2019}t Stop 'Til"), "dont stop til");
        assert_eq!(normalize("A$AP Rocky & M.I.A."), "asap rocky and mia");
        assert_eq!(normalize("911 [zaycev.net]"), "911");
        assert_eq!(normalize("(I Can't Get No) Satisfaction"), "i cant get no satisfaction");
        assert_eq!(normalize("Video"), "video");
        assert_eq!(normalize("Song (Remix)"), "song remix");
        assert_eq!(normalize("Song (feat. X"), "song");
        // Russian: yo is e, "(Official clip, premiere 2019)" is dropped
        assert_eq!(normalize("\u{401}\u{43b}\u{43a}\u{430} - \u{412}\u{441}\u{451} \u{417}\u{430}\u{432}\u{438}\u{441}\u{438}\u{442} (\u{41e}\u{444}\u{438}\u{446}\u{438}\u{430}\u{43b}\u{44c}\u{43d}\u{44b}\u{439} \u{43a}\u{43b}\u{438}\u{43f}, \u{43f}\u{440}\u{435}\u{43c}\u{44c}\u{435}\u{440}\u{430} 2019)"), "\u{435}\u{43b}\u{43a}\u{430} \u{432}\u{441}\u{435} \u{437}\u{430}\u{432}\u{438}\u{441}\u{438}\u{442}");
        // the short i in two characters
        assert_eq!(normalize("\u{41c}\u{43e}\u{438}\u{306}"), normalize("\u{41c}\u{43e}\u{439}"));
    }

    #[test]
    fn variants_in_names() {
        let v = |s: &str| variant_words(s);
        assert!(v("Blinding Lights (Official Video)").is_empty());
        assert_eq!(v("Song (Slowed + Reverb)"), ["slowed", "reverb"]);
        assert_eq!(v("song sped up"), ["sped up"]);
        assert_eq!(v("Song (Speed Up)"), ["sped up"]);
        assert_eq!(v("Nightcore - Song"), ["nightcore"]);
        assert_eq!(v("Song (Somebody Remix)"), ["remix"]);
        assert_eq!(v("Song [8D AUDIO]"), ["8d"]);
        assert_eq!(v("Song - 1 Hour Loop"), ["hour"]);
        assert_eq!(v("Song [Bass Boosted]"), ["bass boosted"]);
        assert_eq!(v("Song - Live at Wembley"), ["live"]);
        assert_eq!(v("Song (Live)"), ["live"]);
        assert_eq!(v("Song - Live"), ["live"]);
        assert_eq!(v("Song cover"), ["cover"]);
        assert_eq!(v("Love Story (Taylor's Version)"), ["new recording"]);
        // ordinary words in a title
        for s in ["Live Forever", "Oasis - Live Forever", "Live and Let Die", "Cover Me", "Acoustic Sunrise", "Chain Reaction Girl", "Live - Lightning Crashes"] {
            assert!(v(s).is_empty(), "{s}");
        }
        // Russian: slowed, sped up, remix, cover, live, karaoke, 8D, bass boosted
        assert_eq!(v("\u{41f}\u{435}\u{441}\u{43d}\u{44f} (\u{437}\u{430}\u{43c}\u{435}\u{434}\u{43b}\u{435}\u{43d}\u{43d}\u{430}\u{44f})"), ["slowed"]);
        assert_eq!(v("\u{41f}\u{435}\u{441}\u{43d}\u{44f} \u{443}\u{441}\u{43a}\u{43e}\u{440}\u{435}\u{43d}\u{43d}\u{430}\u{44f} \u{432}\u{435}\u{440}\u{441}\u{438}\u{44f}"), ["sped up"]);
        assert_eq!(v("\u{41f}\u{435}\u{441}\u{43d}\u{44f} (\u{420}\u{435}\u{43c}\u{438}\u{43a}\u{441})"), ["remix"]);
        assert_eq!(v("\u{41f}\u{435}\u{441}\u{43d}\u{44f} \u{43a}\u{430}\u{432}\u{435}\u{440} \u{43d}\u{430} \u{433}\u{438}\u{442}\u{430}\u{440}\u{435}"), ["cover"]);
        assert_eq!(v("\u{41f}\u{435}\u{441}\u{43d}\u{44f} (\u{43a}\u{43e}\u{43d}\u{446}\u{435}\u{440}\u{442} \u{432} \u{41c}\u{43e}\u{441}\u{43a}\u{432}\u{435})"), ["live"]);
        assert_eq!(v("\u{41f}\u{435}\u{441}\u{43d}\u{44f} \u{43a}\u{430}\u{440}\u{430}\u{43e}\u{43a}\u{435}"), ["karaoke"]);
        assert_eq!(v("\u{41f}\u{435}\u{441}\u{43d}\u{44f} 8\u{414}"), ["8d"]);
        assert_eq!(v("\u{41f}\u{435}\u{441}\u{43d}\u{44f} (\u{431}\u{430}\u{441}\u{441} \u{431}\u{443}\u{441}\u{442})"), ["bass boosted"]);
    }

    #[test]
    fn artists_and_titles() {
        assert!(has_artist("The Weeknd", "TheWeekndVEVO"));
        assert!(has_artist("Eminem, Rihanna", "Eminem - Love The Way You Lie"));
        assert!(has_artist("AC/DC", "ACDC - Thunderstruck"));
        assert!(has_artist("Macklemore & Ryan Lewis", "Macklemore - Thrift Shop"));
        assert!(!has_artist("Muse", "The Museum - Song"));
        assert_eq!(title_gap("Satisfaction (I Can't Get No)", "Rolling Stones - Satisfaction"), Some(6.0));
        assert_eq!(title_gap("Lights", "Blinding Something"), None);
        assert_eq!(kinds_in("System Of A Down - Chop Suey! live Armenia", &track("System of a Down", "Chop Suey!", &[210.0])), ["live"]);
        assert!(kinds_in("Oasis - Live Forever", &track("Oasis", "Live Forever", &[277.0])).is_empty());
        assert_eq!(extra_words("The Weeknd - Blinding Lights vintage dance choreography", &track("The Weeknd", "Blinding Lights", &[200.0])), 3);
    }

    fn entry(dir: &Path, file: &str, secs: f64, artist: &str, title: &str) -> Entry {
        let path = dir.join(file);
        fs::write(&path, b"x").unwrap();
        Entry { path, secs, artist: artist.into(), title: title.into(), size: 1, modified: 1 }
    }

    #[test]
    fn finds_the_right_file() {
        let d = scratch("find");
        let list = [
            entry(&d, "a1.mp3", 200.4, "The Weeknd", "Blinding Lights"),
            entry(&d, "The Weeknd - Blinding Lights (Remix).mp3", 200.2, "", ""),
            entry(&d, "The Weeknd - Blinding Lights (slowed).mp3", 236.0, "The Weeknd", "Blinding Lights"),
            entry(&d, "The_Weeknd_-_Save_Your_Tears_[muzjoy.net].mp3", 215.8, "", ""),
            entry(&d, "03. Starboy.mp3", 230.1, "", ""),
            entry(&d, "track.mp3", 285.0, "\u{41a}\u{418}\u{41d}\u{41e}", "\u{413}\u{440}\u{443}\u{43f}\u{43f}\u{430} \u{43a}\u{440}\u{43e}\u{432}\u{438}"),
        ];
        let name = |t: &Track| find(&list, t).map(|a| a.name);
        assert_eq!(name(&track("The Weeknd", "Blinding Lights", &[263.0, 200.0])).as_deref(), Some("a1.mp3"));
        assert_eq!(name(&track("The Weeknd", "Blinding Lights (Remix)", &[200.0])).as_deref(), Some("The Weeknd - Blinding Lights (Remix).mp3"));
        assert_eq!(name(&track("The Weeknd", "Blinding Lights (Slowed + Reverb)", &[236.5])).as_deref(), Some("The Weeknd - Blinding Lights (slowed).mp3"));
        assert_eq!(name(&track("The Weeknd", "Blinding Lights", &[236.0])), None, "slowed isn't the original");
        assert_eq!(name(&track("The Weeknd", "Blinding Lights", &[210.0])), None, "another length");
        assert_eq!(name(&track("The Weeknd", "Save Your Tears", &[216.0])).as_deref(), Some("The_Weeknd_-_Save_Your_Tears_[muzjoy.net].mp3"));
        assert_eq!(name(&track("The Weeknd", "Starboy", &[230.4])).as_deref(), Some("03. Starboy.mp3"));
        assert_eq!(name(&track("The Weeknd", "Starboy", &[232.2])), None, "no artist: the length has to be exact");
        assert_eq!(name(&track("\u{41a}\u{438}\u{43d}\u{43e}", "\u{413}\u{440}\u{443}\u{43f}\u{43f}\u{430} \u{43a}\u{440}\u{43e}\u{432}\u{438}", &[285.2])).as_deref(), Some("track.mp3"));
        assert_eq!(name(&track("Somebody", "Blinding Lights", &[200.0])), None);
        // the file is gone since it was indexed
        fs::remove_file(d.join("a1.mp3")).unwrap();
        assert_eq!(name(&track("The Weeknd", "Blinding Lights", &[200.0])), None);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_ffmpeg_output() {
        let t = parse_tags("Input #0, mp3, from 'x.mp3':\n  Metadata:\n    title           : Song: Part 2\n    artist          : Somebody\n  Duration: 00:03:20.06, start: 0.025057, bitrate: 320 kb/s\n  Stream #0:0: Audio: mp3\n    Metadata:\n      title : cover\n");
        assert_eq!(t, Tags { secs: 200.06, artist: "Somebody".into(), title: "Song: Part 2".into() });
        assert_eq!(parse_tags("x.mp3: Invalid data found when processing input").secs, 0.0);
        assert_eq!(parse_tags("  Duration: N/A, bitrate: N/A").secs, 0.0);
        assert_eq!(fix_cp1251("Êèíî"), "\u{41a}\u{438}\u{43d}\u{43e}");
        assert_eq!(fix_cp1251("Beyoncé"), "Beyoncé");
    }

    #[test]
    fn folders_and_cache() {
        let d = scratch("index");
        for p in ["Music/Album", "Music/node_modules/x", "Music/.git"] { fs::create_dir_all(d.join(p)).unwrap(); }
        let big = vec![0u8; MIN_SIZE as usize + 1];
        for p in ["Music/a.mp3", "Music/Album/b.FLAC", "Music/node_modules/x/c.mp3", "Music/.git/d.mp3", "Music/notes.txt"] { fs::write(d.join(p), &big).unwrap(); }
        fs::write(d.join("Music/click.wav"), b"small").unwrap();
        assert_eq!(roots(vec![d.join("Music/Album"), d.join("Music"), d.join("Music/Album"), d.join("none")]), [d.join("Music")]);
        let go = AtomicBool::new(false);
        let mut files: Vec<PathBuf> = walk(&[d.join("Music")], &go).into_iter().map(|f| f.0).collect();
        files.sort();
        assert_eq!(files, [d.join("Music").join("Album").join("b.FLAC"), d.join("Music").join("a.mp3")]);

        // a remembered file isn't read again: this ffmpeg doesn't exist
        let cache = d.join("library.json");
        let (path, size, modified) = walk(&[d.join("Music")], &go).into_iter().find(|f| f.0.ends_with("a.mp3")).unwrap();
        let known = Entry { path, secs: 100.0, artist: "A".into(), title: "T".into(), size, modified };
        let gone = Entry { path: d.join("Music").join("gone.mp3"), ..known.clone() };
        save_json(&cache, &vec![known.clone(), gone]).unwrap();
        assert_eq!(index_in(Path::new("no-such-ffmpeg"), &[d.join("Music")], &cache, &go), [known.clone()]);
        let saved: Vec<Entry> = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
        assert_eq!(saved, [known.clone()], "the missing file is forgotten");
        // the file changed: the old tags don't count
        save_json(&cache, &vec![Entry { size: 5, ..known }]).unwrap();
        assert!(index_in(Path::new("no-such-ffmpeg"), &[d.join("Music")], &cache, &go).is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    /// Reads the real folders of this PC: FL_FFMPEG is the path of ffmpeg, CLIPFORGE_DATA a folder for the cache
    #[test]
    #[ignore]
    fn real_index() {
        assert!(std::env::var_os("CLIPFORGE_DATA").is_some(), "set CLIPFORGE_DATA");
        let ff = PathBuf::from(std::env::var_os("FL_FFMPEG").expect("FL_FFMPEG"));
        let go = AtomicBool::new(false);
        for _ in 0..2 {
            let t = std::time::Instant::now();
            let n = index(&ff, &[], &go).len();
            println!("{n} songs in {:.2} s, {} folders", t.elapsed().as_secs_f64(), folders().len());
        }
    }
}
