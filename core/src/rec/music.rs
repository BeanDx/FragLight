// Music in a highlight: track tags and synced lyrics search (LRCLIB).
// Mixing the track in and drawing the lyrics happen in render.rs (post_filter / finish_take).
use serde::Serialize;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

#[derive(Serialize, Default)]
pub struct TrackInfo {
    pub title: String,
    pub artist: String,
    pub duration: f64,
}

// Beats in the track slice [offset, offset+dur), seconds from the slice start (= time in the finished clip).
// Take the low end (kick, bass), log energy every 10 ms, look for sharp rises above a moving
// threshold and keep peaks no closer than 0.28 s apart.
pub fn detect_beats(ff: &Path, track: &str, offset: f64, dur: f64) -> Vec<f64> {
    const RATE: usize = 8000;
    const HOP: usize = 80; // 10 ms
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-loglevel", "error", "-ss", &format!("{offset:.3}"), "-t", &format!("{dur:.3}"), "-i"])
        .arg(track)
        .args(["-af", &format!("lowpass=f=160,aresample={RATE}"), "-ac", "1", "-f", "f32le", "pipe:1"]);
    crate::rec::render::no_window(&mut cmd);
    let Ok(out) = cmd.output() else { return vec![] };
    let samples: Vec<f32> = out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let energy: Vec<f64> = samples.chunks(HOP).map(|c| (1.0 + 1000.0 * c.iter().map(|x| (*x as f64).powi(2)).sum::<f64>()).ln()).collect();
    if energy.len() < 10 { return vec![]; }
    let onset: Vec<f64> = (0..energy.len()).map(|i| if i == 0 { 0.0 } else { (energy[i] - energy[i - 1]).max(0.0) }).collect();
    let mut beats = Vec::new();
    let mut last = f64::NEG_INFINITY;
    for i in 1..onset.len() - 1 {
    // threshold: mean over ±0.5 s with some headroom so quiet parts don't produce fake beats
        let (a, b) = (i.saturating_sub(50), (i + 50).min(onset.len()));
        let mean = onset[a..b].iter().sum::<f64>() / (b - a) as f64;
        let thr = mean * 1.6 + 0.02;
        let lo = i.saturating_sub(5);
        let hi = (i + 6).min(onset.len());
        let is_peak = onset[i] > thr && onset[lo..hi].iter().all(|&o| o <= onset[i]);
        let t = (i * HOP) as f64 / RATE as f64;
        if is_peak && t - last >= 0.28 {
            beats.push(t);
            last = t;
        }
    }
    beats
}

// Envelopes of the whole track for edit rhythm analysis: every 10 ms,
// log energy of the low end (as in detect_beats) and overall loudness
#[derive(Serialize)]
pub struct TrackEnv {
    hop: f64,
    low: Vec<f32>,
    rms: Vec<f32>,
}

pub fn track_env(hlae: String, path: String) -> Result<TrackEnv, String> {
    const RATE: usize = 8000;
    const HOP: usize = 80;
    let ff = crate::rec::ffmpeg::find(&hlae).ok_or(t!("ffmpeg not found"))?;
    let pcm = |af: &str| -> Result<Vec<f32>, String> {
        let mut cmd = Command::new(&ff);
        cmd.args(["-hide_banner", "-loglevel", "error", "-i"]).arg(&path)
            .args(["-af", af, "-ac", "1", "-f", "f32le", "pipe:1"]);
        crate::rec::render::no_window(&mut cmd);
        let out = cmd.output().map_err(|e| format!("ffmpeg: {e}"))?;
        Ok(out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
    };
    let low = pcm(&format!("lowpass=f=160,aresample={RATE}"))?;
    let all = pcm(&format!("aresample={RATE}"))?;
    let sq = |c: &[f32]| c.iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
    Ok(TrackEnv {
        hop: HOP as f64 / RATE as f64,
        low: low.chunks_exact(HOP).map(|c| (1.0 + 1000.0 * sq(c)).ln() as f32).collect(),
        rms: all.chunks_exact(HOP).map(|c| (sq(c) / HOP as f64).sqrt() as f32).collect(),
    })
}

// Beats of the track slice for lyrics whose words land on beats (the "Accent" style).
// Seconds from offset, like detect_beats.
pub fn track_beats(hlae: String, path: String, offset: f64, dur: f64) -> Result<Vec<f64>, String> {
    let ff = crate::rec::ffmpeg::find(&hlae).ok_or(t!("ffmpeg not found"))?;
    Ok(detect_beats(&ff, &path, offset.max(0.0), dur))
}


// HLAE.exe path: if the configured one doesn't exist (settings got reset, say), look in the
// usual install locations. None if HLAE isn't anywhere.
pub fn locate_hlae(current: String) -> Option<String> {
    if !current.is_empty() && Path::new(&current).exists() { return Some(current); }
    let mut cands = vec![
        r"C:\Program Files (x86)\HLAE\HLAE.exe".to_string(),
        r"C:\Program Files\HLAE\HLAE.exe".to_string(),
    ];
    // our own copy, downloaded by the app (hlae.rs)
    cands.push(crate::rec::hlae::own_dir().join("HLAE.exe").to_string_lossy().into_owned());
    for var in ["LOCALAPPDATA", "USERPROFILE"] {
        if let Ok(base) = std::env::var(var) {
            cands.push(format!(r"{base}\HLAE\HLAE.exe"));
            cands.push(format!(r"{base}\Desktop\HLAE\HLAE.exe"));
            cands.push(format!(r"{base}\Downloads\HLAE\HLAE.exe"));
        }
    }
    cands.into_iter().find(|p| Path::new(p).exists())
}

// Title, artist and duration from ffmpeg output
pub fn track_info(hlae: String, path: String) -> Result<TrackInfo, String> {
    let ff = crate::rec::ffmpeg::find(&hlae).ok_or(t!("ffmpeg not found"))?;
    info_with(&ff, &path)
}

pub(crate) fn info_with(ff: &Path, path: &str) -> Result<TrackInfo, String> {
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-i"]).arg(path);
    crate::rec::render::no_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("ffmpeg: {e}"))?;
    let text = String::from_utf8_lossy(&out.stderr).to_string();
    let mut info = TrackInfo::default();
    // tags come in a block before the first Stream: take the first title/artist
    for line in text.lines().take_while(|l| !l.trim_start().starts_with("Stream")) {
        let Some((k, v)) = line.split_once(':') else { continue };
        let (k, v) = (k.trim().to_lowercase(), v.trim());
        if k == "title" && info.title.is_empty() { info.title = clean_tag(v); }
        if k == "artist" && info.artist.is_empty() { info.artist = clean_tag(v); }
        if k == "duration" {
            let t = v.split(',').next().unwrap_or("");
            let p: Vec<f64> = t.split(':').filter_map(|x| x.trim().parse().ok()).collect();
            if p.len() == 3 { info.duration = p[0] * 3600.0 + p[1] * 60.0 + p[2]; }
        }
    }
    if info.title.is_empty() {
        info.title = clean_tag(&Path::new(path).file_stem().map(|s| s.to_string_lossy().replace('_', " ")).unwrap_or_default());
    }
    // without an artist tag the title is often "Artist - Song" (file name or the whole title tag):
    // split it, otherwise the lyrics search looks for a song with that long title and finds nothing
    if info.artist.is_empty() {
        for sep in [" - ", " – ", " — "] {
            if let Some((a, t)) = info.title.clone().split_once(sep) {
                if !a.trim().is_empty() && !t.trim().is_empty() {
                    info.artist = a.trim().to_string();
                    info.title = t.trim().to_string();
                }
                break;
            }
        }
    }
    Ok(info)
}

// Strips source site suffixes: "Song (Muzjoy.net)" -> "Song", "911 [zaycev.net]" -> "911"
fn clean_tag(v: &str) -> String {
    let mut s = v.to_string();
    loop {
        let t = s.trim_end();
        let open = match t.chars().last() { Some(')') => '(', Some(']') => '[', _ => break };
        let Some(i) = t.rfind(open) else { break };
        if !t[i..].contains('.') { break; }
        s = t[..i].to_string();
    }
    s.trim().to_string()
}

// LRCLIB search. The server often answers "busy" (503 or JSON ServerOverload), so retry with a
// growing pause. Returns the raw JSON array of candidates; the caller picks the best one by duration.
// q is a free-text search (for when the exact artist + title search finds nothing).
pub fn lyrics_search(artist: String, title: String, q: Option<String>) -> Result<String, String> {
    let enc = |s: &str| s.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
        _ => format!("%{b:02X}"),
    }).collect::<String>();
    let url = match q.filter(|q| !q.trim().is_empty()) {
        Some(q) => format!("https://lrclib.net/api/search?q={}", enc(&q)),
        None if artist.trim().is_empty() => format!("https://lrclib.net/api/search?track_name={}", enc(&title)),
        None => format!("https://lrclib.net/api/search?track_name={}&artist_name={}", enc(&title), enc(&artist)),
    };
    let mut last = String::new();
    for attempt in 0..7u64 {
        if attempt > 0 { thread::sleep(Duration::from_millis(800 * attempt)); }
        match ureq::get(&url).header("User-Agent", "clipforge (CS2 highlight renderer)").call() {
            Ok(mut r) => {
                let body = r.body_mut().read_to_string().map_err(|e| e.to_string())?;
                if body.trim_start().starts_with('[') { return Ok(body); }
                last = if body.contains("ServerOverload") { t!("server overloaded").into() } else { body.chars().take(120).collect() };
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(t!("LRCLIB isn't responding right now ({last}). Try \"Find lyrics\" again in a minute.", last))
}

