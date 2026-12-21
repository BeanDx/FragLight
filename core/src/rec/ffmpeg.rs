// Where to get ffmpeg. HLAE records through ffmpeg but doesn't ship it: the HLAE installer puts it
// elsewhere (path in HLAE\ffmpeg\ffmpeg.ini) or into HLAE\ffmpeg\bin, and the zip version has none.
// Order: path from ffmpeg.ini → HLAE\ffmpeg\bin → our own copy in %LOCALAPPDATA%\clipforge\ffmpeg
// (downloaded automatically, no need to write to HLAE in Program Files).
use serde::Serialize;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::rec::render::no_window;

fn hlae_dir(hlae: &str) -> Option<PathBuf> {
    Path::new(hlae).parent().map(Path::to_path_buf)
}

// path from HLAE\ffmpeg\ffmpeg.ini ([Ffmpeg] Path=...)
fn from_ini(dir: &Path) -> Option<PathBuf> {
    let ini = fs::read_to_string(dir.join("ffmpeg").join("ffmpeg.ini")).ok()?;
    let p = ini.lines().find_map(|l| l.trim().strip_prefix("Path=").map(|v| PathBuf::from(v.trim())))?;
    p.exists().then_some(p)
}

// ffmpeg that HLAE finds without help
fn hlae_bin(dir: &Path) -> Option<PathBuf> {
    let p = dir.join("ffmpeg").join("bin").join("ffmpeg.exe");
    p.exists().then_some(p)
}

// same folder regardless of letter case and slash direction (settings may keep a differently written path)
fn same_dir(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    n(a) == n(b)
}

fn own_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("clipforge").join("ffmpeg")
}

fn own() -> Option<PathBuf> {
    let p = own_dir().join("ffmpeg.exe");
    p.exists().then_some(p)
}

pub fn find(hlae: &str) -> Option<PathBuf> {
    let dir = hlae_dir(hlae);
    dir.as_deref().and_then(hlae_bin).or_else(|| dir.as_deref().and_then(from_ini)).or_else(own).or_else(installed)
}

// ffmpeg from an installed HLAE: we moved to our own HLAE copy (its zip has no ffmpeg),
// but an older install already has one, so don't download it twice
fn installed() -> Option<PathBuf> {
    [r"C:\Program Files (x86)\HLAE", r"C:\Program Files\HLAE"].iter().find_map(|d| hlae_bin(Path::new(d)))
}

// ffmpeg that has to be passed to HLAE explicitly (not in HLAE\ffmpeg\bin), or None if HLAE finds its own
pub fn for_hlae(hlae: &str) -> Option<PathBuf> {
    let dir = hlae_dir(hlae)?;
    if hlae_bin(&dir).is_some() { return None; }
    from_ini(&dir).or_else(own).or_else(installed)
}

// cfg lines for HLAE recording setting `name` with output params `out` (like mirv_streams settings
// add ffmpeg). With an explicit ffmpeg it's ffmpegEx: path and input are set in full, in pieces
// (options, options+) because the game console limits command length.
pub fn hlae_setting(name: &str, out: &str, exe: Option<&Path>) -> String {
    match exe {
        None => format!("mirv_streams settings add ffmpeg {name} \"{out}\"\n"),
        Some(exe) => format!(
            "mirv_streams settings add ffmpegEx {name} \"\"\n\
             mirv_streams settings edit {name} options \"{{QUOTE}}{}{{QUOTE}} -f rawvideo -pixel_format {{PIXEL_FORMAT}}\"\n\
             mirv_streams settings edit {name} options+ \" -framerate {{FRAMERATE}} -video_size {{WIDTH}}x{{HEIGHT}} -i pipe:0 \"\n\
             mirv_streams settings edit {name} options+ \"{out}\"\n",
            exe.display()
        ),
    }
}

#[derive(Serialize)]
pub struct FfmpegStatus {
    pub path: Option<String>,
    // "hlae": next to HLAE, "ini": path from HLAE's ffmpeg.ini, "own": our copy, null: none
    pub source: Option<String>,
}

pub fn ffmpeg_status(hlae: String) -> FfmpegStatus {
    let dir = hlae_dir(&hlae);
    let (path, source) = if let Some(p) = dir.as_deref().and_then(hlae_bin) { (Some(p), Some("hlae")) }
        else if let Some(p) = dir.as_deref().and_then(from_ini) { (Some(p), Some("ini")) }
        else if let Some(p) = own() { (Some(p), Some("own")) }
        else { (None, None) };
    FfmpegStatus { path: path.map(|p| p.to_string_lossy().into_owned()), source: source.map(String::from) }
}

// Windows ffmpeg builds with stable links: gyan.dev (essentials), BtbN as a fallback (the one
// the HLAE installer uses)
const SOURCES: [&str; 2] = [
    "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
];

pub(crate) fn download(url: &str, dst: &Path, on: &dyn Fn(f64, f64)) -> Result<(), String> {
    let mut resp = ureq::get(url).call().map_err(|e| e.to_string())?;
    let total: u64 = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = resp.body_mut().with_config().limit(1 << 31).reader();
    let mut f = fs::File::create(dst).map_err(|e| e.to_string())?;
    let (mut buf, mut done, mut last) = (vec![0u8; 1 << 16], 0u64, 0u64);
    loop {
        let n = body.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 { break; }
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if done - last > 1 << 20 {
            last = done;
            on(done as f64 / 1048576.0, total as f64 / 1048576.0);
        }
    }
    Ok(())
}

fn find_exe(dir: &Path) -> Option<PathBuf> {
    for e in fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() { if let Some(f) = find_exe(&p) { return Some(f); } }
        else if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("ffmpeg.exe")) { return Some(p); }
    }
    None
}

fn fetch(dir: &Path, on: &dyn Fn(f64, f64)) -> Result<PathBuf, String> {
    let tmp = dir.join("download");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let zip = tmp.join("ffmpeg.zip");
    let mut err = String::new();
    for url in SOURCES {
        if let Err(e) = download(url, &zip, on) { err = e; continue; }
        // tar on Windows 10+ unpacks zip too
        let mut cmd = Command::new("tar");
        cmd.arg("-xf").arg(&zip).arg("-C").arg(&tmp);
        no_window(&mut cmd);
        if !cmd.status().map(|s| s.success()).unwrap_or(false) { err = t!("could not unpack ffmpeg").into(); continue; }
        if let Some(exe) = find_exe(&tmp) {
            fs::copy(&exe, dir.join("ffmpeg.exe")).map_err(|e| e.to_string())?;
            let _ = fs::remove_dir_all(&tmp);
            return Ok(dir.join("ffmpeg.exe"));
        }
        err = t!("no ffmpeg.exe in the archive").into();
    }
    let _ = fs::remove_dir_all(&tmp);
    Err(t!("could not download ffmpeg: {err}", err))
}

// ffmpeg that actually starts: the file existing isn't enough (a broken download, an antivirus
// that blanked it, a blocked file); that was how "CreateProcessW" in the game came about
pub fn works(p: &Path) -> bool {
    let mut cmd = Command::new(p);
    cmd.arg("-version");
    no_window(&mut cmd);
    cmd.output().map(|o| o.status.success() && o.stdout.starts_with(b"ffmpeg")).unwrap_or(false)
}

// Returns the ffmpeg path, downloading our own copy if there's none or it doesn't start
// (progress in MB via ffmpeg-progress)
pub fn ensure_ffmpeg(app: super::host::Sink, hlae: String) -> Result<String, String> {
    let hdir = hlae_dir(&hlae);
    let own_hlae = hdir.clone().filter(|d| same_dir(d, &crate::rec::hlae::own_dir()));
    let candidates = [
        hdir.as_deref().and_then(hlae_bin), hdir.as_deref().and_then(from_ini), own(), installed(),
    ];
    // Our own HLAE finds ffmpeg only in its ffmpeg\bin. An ffmpeg from somewhere else (an old HLAE in
    // Program Files, ffmpeg.ini) used to be passed to the game by full path, and the game failed to start
    // it ("CreateProcessW"): copy a working one next to our HLAE instead
    if let Some(src) = candidates.iter().flatten().find(|p| works(p)) {
        let Some(d) = &own_hlae else { return Ok(src.to_string_lossy().into_owned()) };
        let dst = d.join("ffmpeg").join("bin").join("ffmpeg.exe");
        if *src == dst { return Ok(dst.to_string_lossy().into_owned()); }
        if fs::create_dir_all(dst.parent().unwrap_or(d)).is_ok() && fs::copy(src, &dst).is_ok() && works(&dst) {
            return Ok(dst.to_string_lossy().into_owned());
        }
        return Ok(src.to_string_lossy().into_owned());
    }
    let on = |done: f64, total: f64| { let _ = super::host::emit(&app, "ffmpeg-progress", (done, total)); };
    // HLAE we downloaded ourselves lives in the user folder, so ffmpeg goes straight into its
    // ffmpeg\bin where HLAE finds it on its own; otherwise into our folder
    let dir = match own_hlae {
        Some(d) => d.join("ffmpeg").join("bin"),
        None => own_dir(),
    };
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // a broken ffmpeg.exe in the way gets replaced by the download
    let _ = fs::remove_file(dir.join("ffmpeg.exe"));
    let p = fetch(&dir, &on)?;
    if !works(&p) {
        return Err(t!("ffmpeg downloaded but doesn't start: {path}. An antivirus may be blocking it, add the folder to its exclusions", path = p.display()));
    }
    Ok(p.to_string_lossy().into_owned())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn works_tells_broken_from_real() {
        let dir = std::env::temp_dir().join("fl_ffmpeg_test");
        let _ = fs::create_dir_all(&dir);
        let fake = dir.join("ffmpeg.exe");
        fs::write(&fake, b"not an exe").unwrap();
        assert!(!works(&fake));
        assert!(!works(&dir.join("missing.exe")));
        let _ = fs::remove_dir_all(&dir);
        // a real one, if this PC has it
        let real = own_dir().parent().unwrap().join("hlae").join("ffmpeg").join("bin").join("ffmpeg.exe");
        if real.exists() { assert!(works(&real)); }
    }
}
