// Why CS2 closed mid-recording. The game itself dies silently, but Windows logs the crash:
// "Application Error" (1000) says which module crashed and with what code, "Display" (4101) that the GPU
// driver stopped responding and was restarted (TDR). The module tells who's to blame: driver, HLAE or ReShade.
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

use crate::rec::render::no_window;

// Response lines: "app|<module>|<exception code>" and "tdr|"
fn query(since_secs: u64) -> String {
    let script = format!(
        "$s=(Get-Date).AddSeconds(-{since_secs}); \
Get-WinEvent -FilterHashtable @{{LogName='Application';ProviderName='Application Error';Id=1000;StartTime=$s}} -ErrorAction SilentlyContinue | Where-Object {{ $_.Properties[0].Value -eq 'cs2.exe' }} | Select-Object -First 1 | ForEach-Object {{ \"app|$($_.Properties[3].Value)|$($_.Properties[6].Value)\" }}; \
Get-WinEvent -FilterHashtable @{{LogName='System';ProviderName='Display';Id=4101;StartTime=$s}} -ErrorAction SilentlyContinue | Select-Object -First 1 | ForEach-Object {{ 'tdr|' }}"
    );
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    no_window(&mut cmd);
    cmd.output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// Raw crash lines from the Windows event log over the last week, for the diagnostics report
pub fn recent_events() -> String {
    query(7 * 24 * 3600)
}

// Why the game crashed: short (for the corner notification) and full with advice (for the app window)
#[derive(Clone, Debug, PartialEq)]
pub struct Crash {
    pub short: String,
    pub full: String,
}

fn crash(short: String, hint: &str) -> Crash {
    let full = if hint.is_empty() { short.clone() } else { format!("{short}. {hint}") };
    Crash { short, full }
}

// Explanation from the event log answer; None if Windows logged nothing
pub(crate) fn explain(out: &str) -> Option<Crash> {
    let tdr = out.lines().any(|l| l.trim().starts_with("tdr|"));
    let app = out.lines().find_map(|l| l.trim().strip_prefix("app|").map(|r| {
        let (m, code) = r.split_once('|').unwrap_or((r, ""));
        (m.trim().to_string(), code.trim().trim_start_matches("0x").to_lowercase())
    }));
    let gpu_hint = t!("Most likely the GPU ran out of memory: set the final video to 60 fps or lower the smoothness, turn off Mega quality and Cinematic RTX, update the driver");
    if let Some((m, code)) = app {
        let l = m.to_lowercase();
        let has = |keys: &[&str]| keys.iter().any(|k| l.starts_with(k));
        return Some(if has(&["nvwgf2um", "nvd3dum", "nvoglv", "nvapi", "nvlddmkm", "nvgpucomp"]) {
            crash(t!("Crashed in the NVIDIA driver ({m})", m), gpu_hint)
        } else if has(&["amdxx", "atidxx", "atiumd", "amdxc", "aticfx", "amdihk", "amd_ags"]) {
            crash(t!("Crashed in the AMD driver ({m})", m), gpu_hint)
        } else if has(&["igd", "igxe", "igc", "intel"]) {
            crash(t!("Crashed in the integrated Intel driver ({m})", m), t!("CS2 should run on the discrete GPU: in Windows graphics settings set cs2.exe to \"High performance\""))
        } else if l.starts_with("afxhooksource") {
            crash(t!("Crashed in HLAE ({m})", m), t!("This usually happens after a CS2 update: update HLAE and start the render again"))
        } else if l.starts_with("reshade") {
            crash(t!("Crashed in ReShade ({m})", m), t!("Turn off Cinematic RTX and Mega quality"))
        } else if code == "c0000017" || code == "e0000008" {
            crash(t!("Out of memory ({m})", m), t!("Close other programs, set the final video to 60 fps or lower the smoothness"))
        } else if tdr {
            crash(t!("The GPU driver stopped responding and was restarted").into(), gpu_hint)
        } else {
            crash(t!("Crashed in module {m} (code {code})", m, code), "")
        });
    }
    tdr.then(|| crash(t!("The GPU driver stopped responding and was restarted").into(), gpu_hint))
}

// Fresh CS2 crash dumps (written by the game): the path helps if the cause needs digging into
fn newest_dump(cs2: &Path, since: SystemTime) -> Option<String> {
    let game = cs2.ancestors().nth(3)?;
    [game.join("bin").join("win64"), game.join("csgo")].iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|it| it.flatten())
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("mdmp")))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .filter(|(t, _)| *t >= since)
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p.to_string_lossy().into_owned())
}

// Crash cause since the render started. Windows writes the event a second or two after the crash, so wait up to ~6 s.
pub fn reason(since: SystemTime, cs2: &Path) -> Option<Crash> {
    let secs = since.elapsed().map_or(3600, |d| d.as_secs()) + 10;
    for attempt in 0..3 {
        if attempt > 0 { std::thread::sleep(Duration::from_secs(2)); }
        if let Some(r) = explain(&query(secs)) { return Some(r); }
    }
    newest_dump(cs2, since).map(|p| Crash {
        short: t!("The game crashed and left a crash dump").into(),
        full: t!("Windows didn't log a cause, but the game left a crash dump: {p}", p),
    })
}

// ---- In-game video recording: the ffmpeg that HLAE runs ----
// Its errors show up nowhere, so HLAE runs with FFREPORT and ffmpeg writes a log into the recording folder.
// A non-ASCII path (say, a user name with accents) can't be read from the env variable by ffmpeg, then there's no log.
pub fn ffreport(dir: &Path) -> Option<String> {
    let p = dir.to_string_lossy().replace('\\', "/");
    p.is_ascii().then(|| format!("file={}/{FFLOG}%p-%t.log:level=24", p.replace(':', "\\:")))
}

const FFLOG: &str = "ffmpeg_rec_";

fn fflogs(dir: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir).map(|it| it.flatten().map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(FFLOG)))
        .collect()).unwrap_or_default()
}

pub fn remove_fflogs(dir: &Path) {
    for p in fflogs(dir) { let _ = std::fs::remove_file(p); }
}

// Readable cause from an ffmpeg log; None if there are no errors in it
pub(crate) fn explain_ffmpeg(log: &str) -> Option<String> {
    let bad = |l: &str| {
        let l = l.to_lowercase();
        ["error", "failed", "invalid", "out of memory", "cannot", "no capable", "not supported"].iter().any(|k| l.contains(k))
    };
    // the first report lines are the command line and version, words like "error" show up there in options
    let lines: Vec<&str> = log.lines().filter(|l| !l.starts_with("ffmpeg started") && !l.starts_with("Command line") && !l.starts_with('"') && !l.starts_with("Report written")).filter(|l| bad(l)).collect();
    let first = lines.first()?;
    let all = lines.join("\n").to_lowercase();
    Some(if all.contains("out of memory") || all.contains("outofmemory") {
        t!("the GPU encoder ran out of video memory: the game took it").into()
    } else if all.contains("invalid level") || all.contains("invalid param") {
        t!("the GPU encoder doesn't accept this resolution and frame rate").into()
    } else if all.contains("mfx") || all.contains("qsv") {
        t!("the integrated Intel encoder (Quick Sync) didn't start, usually because of an old Intel driver").into()
    } else if all.contains("nvenc") || all.contains("nvcuda") || all.contains("cuda") || all.contains("no capable devices") {
        t!("the NVIDIA encoder (NVENC) didn't start: update the NVIDIA driver").into()
    } else if all.contains("amf") {
        t!("the AMD encoder (AMF) didn't start: update the AMD driver").into()
    } else {
        t!("ffmpeg error: {err}", err = first.trim().chars().take(160).collect::<String>())
    })
}

// Cause from the recording ffmpeg logs (first log with an error)
pub fn encoder_error(dir: &Path) -> Option<String> {
    fflogs(dir).iter().filter_map(|p| std::fs::read(p).ok()).find_map(|b| explain_ffmpeg(&String::from_utf8_lossy(&b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_ffmpeg_errors() {
        let head = "ffmpeg started on 2026-12-03 at 20:01:02\nCommand line:\n\"ffmpeg.exe\" -f rawvideo -i pipe:0 -c:v h264_nvenc -loglevel error\n";
        assert!(explain_ffmpeg(&format!("{head}[h264_nvenc @ 0x1] OpenEncodeSessionEx failed: out of memory (10): (no details)\n")).unwrap().contains("video memory"));
        assert!(explain_ffmpeg(&format!("{head}[h264_nvenc @ 0x1] InitializeEncoder failed: invalid param (8): Invalid Level.\n")).unwrap().contains("resolution"));
        assert!(explain_ffmpeg(&format!("{head}[h264_qsv @ 0x1] Error initializing an internal MFX session: unsupported (-3)\n")).unwrap().contains("Intel"));
        assert!(explain_ffmpeg(&format!("{head}[h264_nvenc @ 0x1] Cannot load nvcuda.dll\n")).unwrap().contains("NVENC"));
        assert!(explain_ffmpeg(&format!("{head}pipe:0: Invalid data found when processing input\n")).unwrap().starts_with("ffmpeg error"));
        // only the header in the log, no error
        assert_eq!(explain_ffmpeg(head), None);
    }

    #[test]
    fn ffreport_escapes_drive_colon() {
        assert_eq!(ffreport(Path::new(r"D:\clips\.clipforge_tmp\x")).unwrap(), r"file=D\:/clips/.clipforge_tmp/x/ffmpeg_rec_%p-%t.log:level=24");
        assert_eq!(ffreport(Path::new(r"C:\Users\Jürgen\clips")), None);
    }

    #[test]
    fn explains_by_module() {
        let s = |out: &str| explain(out).unwrap().short;
        assert_eq!(s("app|nvwgf2umx.dll|0xc0000005\n"), "Crashed in the NVIDIA driver (nvwgf2umx.dll)");
        assert!(explain("app|nvwgf2umx.dll|c0000005").unwrap().full.contains("ran out of memory"));
        assert!(s("app|amdxx64.dll|c0000005").contains("AMD driver"));
        assert!(s("app|AfxHookSource2.dll|c0000005").contains("HLAE"));
        assert!(s("app|ReShade64.dll|c0000005").contains("ReShade"));
        assert!(s("app|igd10iumd64.dll|c0000005").contains("Intel"));
        assert!(s("app|KERNELBASE.dll|c0000017").contains("Out of memory"));
        assert!(s("app|engine2.dll|c0000005\ntdr|").contains("restarted"));
        let other = explain("app|engine2.dll|c0000005").unwrap();
        assert_eq!((other.short.as_str(), other.full.as_str()), ("Crashed in module engine2.dll (code c0000005)", "Crashed in module engine2.dll (code c0000005)"));
        assert!(s("tdr|\n").contains("restarted"));
        assert_eq!(explain(""), None);
    }

    // read-only: CS2 crashes on this PC over the last day (cargo test -- --ignored --nocapture)
    #[test]
    #[ignore]
    fn show_crashes_here() {
        let out = query(86400);
        println!("raw: {out:?}\n-> {:?}", explain(&out));
    }
}
