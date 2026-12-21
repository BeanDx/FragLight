// Diagnostics report: one text file with everything needed to find out why something doesn't work,
// to send along with a bug report. No keys, no demo contents; the user's profile path is masked.
use crate::settings::Settings;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

fn dir() -> PathBuf {
    crate::util::data_dir().join("diagnostics")
}

fn line(out: &mut String, k: &str, v: impl std::fmt::Display) {
    let _ = writeln!(out, "{k:<24}{v}");
}

fn head(out: &mut String, title: &str) {
    let _ = writeln!(out, "\n== {title} ==");
}

fn exists(p: &str) -> String {
    if p.is_empty() { "(not set)".into() } else { format!("{p}  [{}]", if Path::new(p).exists() { "found" } else { "MISSING" }) }
}

/// Size of a folder in bytes, capped so a huge cache can't stall the report
fn size(p: &Path, budget: &mut u32) -> u64 {
    let Ok(rd) = fs::read_dir(p) else { return fs::metadata(p).map(|m| m.len()).unwrap_or(0) };
    let mut sum = 0;
    for e in rd.flatten() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let path = e.path();
        sum += if path.is_dir() { size(&path, budget) } else { e.metadata().map(|m| m.len()).unwrap_or(0) };
    }
    sum
}

fn mb(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1048576.0)
}

/// Last lines of a text file (the game's console.log grows all session)
fn tail(p: &Path, lines: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(48 * 1024))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let all: Vec<&str> = text.lines().collect();
    Some(all[all.len().saturating_sub(lines)..].join("\n"))
}

fn os_version() -> String {
    let mut cmd = std::process::Command::new("cmd");
    cmd.args(["/C", "ver"]);
    crate::util::no_window(&mut cmd);
    cmd.output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Hide the Windows user name: the profile path becomes %USERPROFILE%
fn mask(text: String) -> String {
    let Some(home) = std::env::var_os("USERPROFILE").map(|h| h.to_string_lossy().into_owned()).filter(|h| h.len() > 3) else { return text };
    let mut text = text;
    for variant in [home.clone(), home.replace('\\', "/"), home.replace('\\', "\\\\")] {
        let (mut out, mut rest) = (String::new(), text.as_str());
        let lower = variant.to_lowercase();
        while let Some(i) = rest.to_lowercase().find(&lower) {
            out.push_str(&rest[..i]);
            out.push_str("%USERPROFILE%");
            rest = &rest[i + variant.len()..];
        }
        out.push_str(rest);
        text = out;
    }
    text
}

pub fn report(s: &Settings) -> String {
    let mut o = String::new();
    let now = crate::util::Local::at(crate::util::now_ms());
    let _ = writeln!(o, "FragLight diagnostics");
    line(&mut o, "created", format!("{} {:02}:{:02}", now.day_key(), now.h, now.mi));
    line(&mut o, "app version", env!("CARGO_PKG_VERSION"));
    line(&mut o, "windows", os_version());
    line(&mut o, "language", &s.lang);
    line(&mut o, "graphics backend", &s.gpu);

    head(&mut o, "paths");
    line(&mut o, "cs2.exe", exists(&s.paths.cs2));
    line(&mut o, "HLAE", exists(&s.paths.hlae));
    line(&mut o, "highlights folder", exists(&s.paths.out));
    line(&mut o, "data folder", crate::util::data_dir().display());

    head(&mut o, "game");
    match crate::gamever::read(&s.paths.cs2) {
        Some(b) => line(&mut o, "CS2 build", format!("{} (client {}, {})", b.patch, b.client, b.date)),
        None => line(&mut o, "CS2 build", "unknown (steam.inf not found)"),
    }
    let own = crate::rec::hlae::own_dir();
    line(&mut o, "own HLAE copy", fs::read_to_string(own.join("clipforge_version.txt")).map(|t| t.trim().to_string()).unwrap_or_else(|_| "none".into()));
    line(&mut o, "own ffmpeg", if own.join("ffmpeg").join("bin").join("ffmpeg.exe").is_file() { "present" } else { "none" });
    if let Some(csgo) = crate::s2v::csgo_dir(&s.paths.cs2) {
        line(&mut o, "pak01_dir.vpk", if csgo.join("pak01_dir.vpk").is_file() { "present" } else { "MISSING" });
    }

    head(&mut o, "settings");
    line(&mut o, "video default", format!("{} {} stretch={}", s.video_default.aspect, s.video_default.res_id, s.video_default.stretch));
    line(&mut o, "start key", &s.start_key);
    line(&mut o, "lobby from memory", s.lobby_mem);
    line(&mut o, "FACEIT key", if s.faceit_key.is_empty() { "not set" } else { "set" });
    line(&mut o, "setup finished", s.setup_done);

    head(&mut o, "system");
    for g in crate::system::gpus() {
        let vram = g.vram.map(|b| format!(", {:.0} GB", b as f64 / 1073741824.0)).unwrap_or_default();
        line(&mut o, "GPU", format!("{} (driver {}{vram})", g.name, if g.date.is_empty() { "?" } else { &g.date }));
    }
    let free = |p: &str| crate::system::free_bytes(Path::new(p)).map(|b| format!("{:.1} GB", b as f64 / 1073741824.0)).unwrap_or_else(|| "?".into());
    line(&mut o, "free (highlights)", free(&s.paths.out));
    line(&mut o, "free (data)", free(&crate::util::data_dir().to_string_lossy()));
    line(&mut o, "on battery", crate::system::on_battery());

    head(&mut o, "data folder sizes");
    let mut budget = 200_000;
    if let Ok(rd) = fs::read_dir(crate::util::data_dir()) {
        let mut rows: Vec<(String, u64)> = rd.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), size(&e.path(), &mut budget))).collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1));
        for (n, b) in rows.iter().take(25) {
            line(&mut o, n, mb(*b));
        }
    }

    head(&mut o, "CS2 crashes in Windows event log (7 days)");
    let ev = crate::rec::crash::recent_events();
    let _ = writeln!(o, "{}", if ev.trim().is_empty() { "none" } else { ev.trim() });

    if let Some(csgo) = crate::s2v::csgo_dir(&s.paths.cs2) {
        head(&mut o, "end of the game's console.log");
        let _ = writeln!(o, "{}", tail(&csgo.join("console.log"), 120).unwrap_or_else(|| "not found".into()));
    }
    mask(o)
}

/// Writes the report to data\diagnostics and returns its path. Only the five latest files are kept.
pub fn save(s: &Settings) -> Result<PathBuf, String> {
    let text = report(s);
    let d = dir();
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let now = crate::util::Local::at(crate::util::now_ms());
    let p = d.join(format!("fraglight-diag-{:04}{:02}{:02}-{:02}{:02}.txt", now.y, now.mo, now.d, now.h, now.mi));
    fs::write(&p, text).map_err(|e| e.to_string())?;
    let mut old: Vec<PathBuf> = fs::read_dir(&d).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    old.sort();
    for f in old.iter().rev().skip(5) {
        let _ = fs::remove_file(f);
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_profile_path() {
        // SAFETY: tests in this module don't read the variable concurrently
        unsafe { std::env::set_var("USERPROFILE", r"C:\Users\someone") };
        let m = mask(r"a C:\Users\Someone\x and C:/Users/someone/y".to_string());
        assert_eq!(m, r"a %USERPROFILE%\x and %USERPROFILE%/y");
    }

    // read-only: the report for this PC's settings (cargo test -- --ignored --nocapture)
    #[test]
    #[ignore]
    fn show_report_here() {
        println!("{}", report(&crate::settings::load()));
    }
}
