// Highlights: finished clips in the output folder. Thumbnails are cached next to the clips in
// .clipforge_thumbs.
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

const THUMBS: &str = ".clipforge_thumbs";

#[derive(Debug, Clone, Default)]
pub struct ClipFile {
    pub name: String,
    pub path: String,
    pub size: u64,
    /// ms since 1970
    pub modified: u64,
    /// from the name the render gives: "2026-10-31 02-26-59 R15 4K.mp4"
    pub date: Option<(i32, u32, u32, u32, u32)>,
    pub round: Option<u32>,
    pub kills: u32,
    /// merged reel: "... reel 3 clips.mp4"
    pub reel: u32,
}

fn mtime(p: &Path) -> u64 {
    fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64)
}

fn digits(s: &str) -> Option<u32> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// The light copy of a video, made for phones
pub fn is_phone(name: &str) -> bool {
    name.strip_suffix(".mp4").is_some_and(|n| n.ends_with(crate::rec::render::PHONE))
}

pub fn parse_name(name: &str) -> (Option<(i32, u32, u32, u32, u32)>, Option<u32>, u32, u32) {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let mut words = stem.split(' ');
    let date = (|| {
        let d: Vec<&str> = words.next()?.split('-').collect();
        let t: Vec<&str> = words.next()?.split('-').collect();
        if d.len() != 3 || t.len() != 3 || d[0].len() != 4 {
            return None;
        }
        Some((digits(d[0])? as i32, digits(d[1])?, digits(d[2])?, digits(t[0])?, digits(t[1])?))
    })();
    let (mut round, mut kills, mut reel) = (None, 0, 0);
    let rest: Vec<&str> = if date.is_some() { stem.split(' ').skip(2).collect() } else { vec![] };
    for (i, w) in rest.iter().enumerate() {
        if let Some(r) = w.strip_prefix('R').and_then(digits) {
            round = Some(r);
        } else if let Some(k) = w.strip_suffix('K').and_then(digits).filter(|k| *k <= 9) {
            kills = k;
        } else if *w == "reel" {
            reel = rest.get(i + 1).and_then(|n| digits(n)).unwrap_or(0);
        }
    }
    (date, round, kills, reel)
}

pub fn list_clips(out: &str) -> Vec<ClipFile> {
    let dir = PathBuf::from(out);
    let Ok(rd) = fs::read_dir(&dir) else { return vec![] };
    let mut list: Vec<ClipFile> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4")))
        .map(|p| {
            let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let (date, round, kills, reel) = parse_name(&name);
            ClipFile { size: fs::metadata(&p).map_or(0, |m| m.len()), modified: mtime(&p), path: p.to_string_lossy().to_string(), name, date, round, kills, reel }
        })
        .collect();
    list.sort_by(|a, b| b.modified.cmp(&a.modified));
    list
}

/// Cached thumbnail that isn't older than the clip: frame path and duration, no ffmpeg needed
pub fn cached_thumb(path: &str) -> Option<(String, f64)> {
    let src = Path::new(path);
    let dir = src.parent()?.join(THUMBS);
    let stem = src.file_stem()?.to_string_lossy().to_string();
    let (jpg, meta) = (dir.join(format!("{stem}.jpg")), dir.join(format!("{stem}.json")));
    if !jpg.exists() || mtime(&jpg) < mtime(src) {
        return None;
    }
    let v: Value = serde_json::from_str(&fs::read_to_string(&meta).ok()?).ok()?;
    Some((jpg.to_string_lossy().into_owned(), v["dur"].as_f64().unwrap_or(0.0)))
}

/// Thumbnail is the frame 2.5 s before the end (usually the final frag); duration comes from ffmpeg output
pub fn thumb(hlae: &str, path: &str) -> Option<(String, f64)> {
    if let Some(t) = cached_thumb(path) {
        return Some(t);
    }
    let src = Path::new(path);
    let dir = src.parent()?.join(THUMBS);
    fs::create_dir_all(&dir).ok()?;
    let stem = src.file_stem()?.to_string_lossy().to_string();
    let (jpg, meta) = (dir.join(format!("{stem}.jpg")), dir.join(format!("{stem}.json")));
    let ff = crate::ffmpeg::find(hlae)?;
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-y", "-sseof", "-2.5", "-i"]).arg(src).args(["-frames:v", "1", "-vf", "scale=640:-2", "-q:v", "4"]).arg(&jpg);
    crate::util::no_window(&mut cmd);
    let o = cmd.output().ok()?;
    let log = String::from_utf8_lossy(&o.stderr);
    let dur = log
        .split("Duration: ")
        .nth(1)
        .and_then(|s| s.split(',').next())
        .map(|t| t.trim().split(':').filter_map(|x| x.parse::<f64>().ok()).fold(0.0, |a, x| a * 60.0 + x))
        .unwrap_or(0.0);
    if !jpg.exists() {
        return None;
    }
    let t = jpg.to_string_lossy().into_owned();
    let _ = fs::write(&meta, serde_json::json!({ "thumb": t, "dur": dur }).to_string());
    Some((t, dur))
}

pub fn play(path: &str) -> Result<(), String> {
    Command::new("explorer").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Shows a file in its folder, a folder is just opened
pub fn reveal(path: &str) -> Result<(), String> {
    let mut cmd = Command::new("explorer");
    let arg = reveal_arg(path);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(&mut cmd, arg);
    #[cfg(not(windows))]
    cmd.arg(arg);
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Explorer wants /select,"path": quotes around the whole argument, as a plain arg() puts them when the
/// path has spaces, make it open Documents instead. It doesn't know forward slashes either
fn reveal_arg(path: &str) -> String {
    let dir = Path::new(path).is_dir();
    let path = path.replace('/', "\\");
    if dir { format!("\"{path}\"") } else { format!("/select,\"{path}\"") }
}

/// Only ever to the Recycle Bin so the clip can be restored; the thumbnail goes right away
pub fn trash(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if !p.is_file() {
        return Err(t!("file not found").into());
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW};
    // the path list ends with two nulls
        let from: Vec<u16> = path.encode_utf16().chain([0, 0]).collect();
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16;
        let r = SHFileOperationW(&mut op);
        if r != 0 || p.exists() {
        return Err(t!("couldn't move to the Recycle Bin (code {r})", r));
        }
    }
    if let (Some(dir), Some(stem)) = (p.parent(), p.file_stem()) {
        let stem = stem.to_string_lossy();
        let _ = fs::remove_file(dir.join(THUMBS).join(format!("{stem}.jpg")));
        let _ = fs::remove_file(dir.join(THUMBS).join(format!("{stem}.json")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{parse_name, reveal_arg};

    #[test]
    fn names() {
        assert_eq!(parse_name("2026-10-31 02-26-59 R15 4K.mp4"), (Some((2026, 10, 31, 2, 26)), Some(15), 4, 0));
        assert_eq!(parse_name("2026-10-31 02-26-59 reel 3 clips.mp4"), (Some((2026, 10, 31, 2, 26)), None, 0, 3));
        assert_eq!(parse_name("my clip.mp4"), (None, None, 0, 0));
        // a light copy is told from its video by the name
        assert_eq!(parse_name("2026-10-31 02-26-59 reel 3 clips (phone).mp4").3, 3);
        assert_eq!(["R15 4K (phone).mp4", "R15 4K.mp4"].map(super::is_phone), [true, false]);
    }

    #[test]
    fn explorer_gets_the_path_in_quotes() {
        assert_eq!(reveal_arg("C:/Videos/2026-12-22 18-23-47 R09 3K.mp4"), "/select,\"C:\\Videos\\2026-12-22 18-23-47 R09 3K.mp4\"");
        let dir = std::env::temp_dir();
        assert!(!reveal_arg(&dir.to_string_lossy()).starts_with("/select"));
    }
}
