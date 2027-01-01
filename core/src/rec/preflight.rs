// System check before rendering: better to say it upfront than fail mid-recording.
// Disk space (from the raw recording size estimate), folder access, game and HLAE paths, GPU driver,
// running on battery. Errors block the render, warnings ask first.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use serde::{Deserialize, Serialize};

use crate::rec::render::no_window;

#[derive(Serialize)]
pub struct Issue {
    level: &'static str, // "error" | "warn"
    // English template with {0} slots; translated here, filled in job.rs
    text: &'static str,
    args: Vec<String>,
}

fn issue(level: &'static str, text: &'static str, args: Vec<String>) -> Issue {
    Issue { level, text: crate::i18n::tr(text), args }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    out: String,
    cs2: String,
    hlae: String,
    demo: String,
    width: u32,
    height: u32,
    rec_fps: u32,
    // seconds recorded across all clips (with replays); 0 means no recording (rebuilding the last render)
    seconds: f64,
    // seconds of the longest clip: raw footage only exists for a couple of clips at a time
    #[serde(default)]
    max_clip_seconds: f64,
    gpu: bool,
    // the demo gets rewritten with skins, so a copy of it lands next to it
    skins: bool,
    // Mega quality: width×height is already the doubled frame, a window that size has to fit the screen
    #[serde(default)]
    ultra: bool,
}

const GB: f64 = 1024.0 * 1024.0 * 1024.0;

fn gb(b: f64) -> String {
    format!("{:.1}", b / GB)
}

// Free space on the folder's drive (or its nearest existing parent)
pub(crate) fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let existing = dir.ancestors().find(|p| p.exists())?;
    let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

// Raw HLAE recording: on GPU q=18 ≈ 1.6 bits per pixel (measured: 1280×960, 360 fps, 91 s → 8.3 GB),
// on CPU (x264 crf 22 slow) ≈ 0.12.
fn raw_bytes(p: &Plan, seconds: f64) -> f64 {
    let bpp = if p.gpu { 1.6 } else { 0.12 };
    p.width as f64 * p.height as f64 * p.rec_fps as f64 * seconds * bpp / 8.0
}

// Peak space needed. Each clip's raw footage is deleted (or cached while there's room, see
// KEEP_RAW_FREE in render.rs) right after it's merged, so at any time there's the clip being
// recorded and the previous one being merged, not the whole recording. Finished clips (normal
// frame rate, crf compression) weigh about 1% of the raw footage; we reserve 2%.
fn estimate_bytes(p: &Plan) -> f64 {
    let clip = if p.max_clip_seconds > 0.0 { p.max_clip_seconds } else { p.seconds };
    raw_bytes(p, (clip * 2.0).min(p.seconds)) + raw_bytes(p, p.seconds) * 0.02
}

fn dir_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir).map(|it| it.flatten().map(|e| match e.file_type() {
        Ok(t) if t.is_dir() => dir_bytes(&e.path()),
        _ => e.metadata().map(|m| m.len()).unwrap_or(0),
    }).sum()).unwrap_or(0)
}

pub(crate) fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() { return false; }
    let probe = dir.join(".clipforge_write_test");
    let ok = std::fs::write(&probe, b"ok").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

fn on_battery() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 { return false; }
    // ACLineStatus 0 means on battery; BatteryFlag 128 means there's no battery at all
    s.ACLineStatus == 0 && s.BatteryFlag != 128
}

struct Gpu {
    name: String,
    date: String, // yyyy-MM-dd
    // VRAM in bytes; None when the driver doesn't report it (happens with integrated GPUs)
    vram: Option<u64>,
}

// VRAM comes from the registry (HardwareInformation.qwMemorySize): Win32_VideoController.AdapterRAM
// is 32-bit and can't show more than 4 GB.
const GPU_QUERY: &str = "$m=@{}; Get-ChildItem 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}' -ErrorAction SilentlyContinue | ForEach-Object { $p = Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue; if ($p.DriverDesc -and $p.'HardwareInformation.qwMemorySize') { $m[$p.DriverDesc] = $p.'HardwareInformation.qwMemorySize' } }; \
Get-CimInstance Win32_VideoController | ForEach-Object { \"$($_.Name)|$(if ($_.DriverDate) { $_.DriverDate.ToString('yyyy-MM-dd') })|$($m[$_.Name])\" }";

fn parse_gpu(line: &str) -> Option<Gpu> {
    let mut it = line.trim().splitn(3, '|');
    let name = it.next()?.trim().to_string();
    let date = it.next()?.trim().to_string();
    let vram = it.next().and_then(|v| v.trim().parse::<u64>().ok()).filter(|&v| v > 0);
    (!name.is_empty()).then_some(Gpu { name, date, vram })
}

// PowerShell takes about a second to start, so this runs once per app launch.
fn gpus() -> &'static Vec<Gpu> {
    static GPUS: OnceLock<Vec<Gpu>> = OnceLock::new();
    GPUS.get_or_init(|| {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", GPU_QUERY]);
        no_window(&mut cmd);
        let Ok(out) = cmd.output() else { return vec![] };
        String::from_utf8_lossy(&out.stdout).lines().filter_map(parse_gpu).collect()
    })
}

// The "biggest" GPU and its memory in GB (for Unreal Engine render requirements)
pub(crate) fn main_gpu() -> Option<(String, f64)> {
    let g = gpus().iter().filter(|g| g.vram.is_some()).max_by_key(|g| g.vram)?;
    Some((g.name.clone(), g.vram? as f64 / GB))
}

// Recording faster than this (or Mega quality, a 4x bigger frame) on a GPU with less than LOW_VRAM_GB
// is already risky: CS2, HLAE and the encoder share the memory and the game silently crashes at the
// start of a clip (seen on an RTX 3050 Laptop 4 GB: 240 fps × smoothness 3 = 720 fps)
const HEAVY_REC_FPS: u32 = 360;
const LOW_VRAM_GB: f64 = 6.0;

// The "biggest" GPU (the game runs on the discrete one) and its memory, if that's too little for this recording
fn low_vram(gpus: &[Gpu], rec_fps: u32, ultra: bool) -> Option<(String, f64)> {
    if rec_fps <= HEAVY_REC_FPS && !ultra { return None; }
    let g = gpus.iter().filter(|g| g.vram.is_some()).max_by_key(|g| g.vram)?;
    let gb = g.vram? as f64 / GB;
    // the driver reports 4 GB cards as 3.9–4.0
    (gb < LOW_VRAM_GB - 0.5).then(|| (g.name.clone(), gb))
}

// GPU names (for the Mega quality hint about where to enable VSR / DSR)
pub(crate) fn gpu_names() -> Vec<String> {
    gpus().iter().map(|g| g.name.clone()).collect()
}

// Days since 1970-01-01 (Hinnant's algorithm)
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn driver_age_days(date: &str) -> Option<i64> {
    let mut it = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64 / 86400;
    Some(now - days_from_civil(y, m, d))
}

fn check_gpus(v: &mut Vec<Issue>) {
    for g in gpus() {
        let lower = g.name.to_lowercase();
        if lower.contains("microsoft basic display") {
            v.push(issue("warn", "No GPU driver installed (using \"{0}\"): recording will be very slow and GPU encoding won't work", vec![g.name.clone()]));
            continue;
        }
            // virtual adapters (Parsec, Remote Desktop and so on) are skipped
        let real = ["nvidia", "geforce", "radeon", "amd", "intel"].iter().any(|k| lower.contains(k));
        if !real { continue; }
        if let Some(age) = driver_age_days(&g.date).filter(|a| *a > 365) {
            v.push(issue("warn", "The {0} driver is from {1}, over {2} months old. With an old driver CS2 and the video encoder crash more often", vec![g.name.clone(), g.date.clone(), (age / 30).to_string()]));
        }
    }
}

fn run(p: &Plan) -> Vec<Issue> {
    let mut v = Vec::new();
    let recording = p.seconds > 0.0;
    if recording {
        if !Path::new(&p.cs2).is_file() {
            v.push(issue("error", "cs2.exe not found: {0}. Set the path in Settings", vec![p.cs2.clone()]));
        }
        if !Path::new(&p.hlae).is_file() {
            v.push(issue("error", "HLAE.exe not found: {0}. Set the path in Settings", vec![p.hlae.clone()]));
        }
        if !p.demo.is_empty() && !Path::new(&p.demo).is_file() {
            v.push(issue("error", "The demo is gone from disk: {0}", vec![p.demo.clone()]));
        }
    }
    let out = PathBuf::from(&p.out);
    if p.out.trim().is_empty() || !writable(&out) {
        v.push(issue("error", "Can't write to the highlights folder: {0}. Pick another one in Settings", vec![p.out.clone()]));
    } else if let Some(mut free) = free_bytes(&out).map(|f| f as f64) {
        // a new recording deletes the previous render's raw footage (kept for "Rebuild without the game") right at the start
        if recording { free += dir_bytes(&out.join(crate::rec::render::LAST_DIR)) as f64; }
        let mut need = estimate_bytes(p);
        if p.skins {
            need += std::fs::metadata(&p.demo).map(|m| m.len() as f64).unwrap_or(0.0);
        }
        need += 0.5 * GB;
        if free < need {
            v.push(issue("error", "Not enough disk space: {0} GB free, recording needs about {1} GB. Free up space or pick a folder on another drive", vec![gb(free), gb(need)]));
        } else if free - need < 3.0 * GB {
            v.push(issue("warn", "Disk space is tight: {0} GB free, recording takes about {1} GB", vec![gb(free), gb(need)]));
        }
    }
    if recording {
        check_gpus(&mut v);
        if let Some((name, mem)) = low_vram(gpus(), p.rec_fps, p.ultra) {
            let text = if p.ultra {
                "{0} has only {1} GB of video memory, and recording will run at {2} fps at double resolution. CS2 may silently crash when a clip starts. Turn off Max quality, set the final video to 60 fps or lower the smoothness"
            } else {
                "{0} has only {1} GB of video memory, and recording will run at {2} fps. CS2 may silently crash when a clip starts. Set the final video to 60 fps or lower the smoothness"
            };
            v.push(issue("warn", text, vec![name, format!("{mem:.0}"), p.rec_fps.to_string()]));
        }
        if p.ultra && !crate::rec::display::can_fit(p.width, p.height) {
            v.push(issue("warn", "Mega quality needs a screen bigger than {0}x{1} and there's no such mode. Enable AMD VSR (Adrenalin → gear → Display → Virtual Super Resolution) or NVIDIA DSR, otherwise clips are recorded at normal resolution", vec![p.width.to_string(), p.height.to_string()]));
        }
        if on_battery() {
            v.push(issue("warn", "The laptop is on battery: the GPU may clock down and recording gets slower. Better plug in the charger", vec![]));
        }
    }
    v
}

pub fn preflight(plan: Plan) -> Vec<Issue> {
    run(&plan)
}

// Quick summary for Settings: GPUs with driver dates and free space in the highlights folder
#[derive(Serialize)]
pub struct SystemInfo {
    gpus: Vec<(String, String)>,
    free_gb: Option<String>,
    battery: bool,
}

pub fn system_info(out: String) -> SystemInfo {
    (move || SystemInfo {
        gpus: gpus().iter().map(|g| (g.name.clone(), g.date.clone())).collect(),
        free_gb: free_bytes(Path::new(&out)).map(|f| gb(f as f64)),
        battery: on_battery(),
    })()
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: u64 = 1024 * 1024 * 1024;

    fn gpu(name: &str, vram: Option<u64>) -> Gpu {
        Gpu { name: name.into(), date: "2025-01-01".into(), vram }
    }

    #[test]
    fn parses_gpu_lines() {
        let g = parse_gpu("NVIDIA GeForce RTX 3050 Laptop GPU|2025-03-10|4294967296").unwrap();
        assert_eq!((g.name.as_str(), g.date.as_str(), g.vram), ("NVIDIA GeForce RTX 3050 Laptop GPU", "2025-03-10", Some(4 * G)));
            // integrated memory may be missing from the registry
        assert_eq!(parse_gpu("Intel(R) UHD Graphics|2022-05-01|").unwrap().vram, None);
        assert!(parse_gpu("|2022-05-01|").is_none());
    }

    #[test]
    fn warns_on_heavy_recording_with_little_vram() {
        let laptop = [gpu("Intel(R) UHD Graphics", None), gpu("NVIDIA GeForce RTX 3050 Laptop GPU", Some(4 * G))];
        // 240 fps × smoothness 3
        let (name, gb) = low_vram(&laptop, 720, false).unwrap();
        assert_eq!(name, "NVIDIA GeForce RTX 3050 Laptop GPU");
        assert_eq!(format!("{gb:.0}"), "4");
        // 60 × 3 and 120 × 3 are normal recordings, no warning
        assert!(low_vram(&laptop, 360, false).is_none());
        // Mega quality is heavy at any frame rate
        assert!(low_vram(&laptop, 180, true).is_some());
        // a big card gets no warning; neither does one without memory info
        assert!(low_vram(&[gpu("AMD Radeon RX 9070 GRE", Some(12 * G))], 960, true).is_none());
        assert!(low_vram(&[gpu("NVIDIA GeForce RTX 3050", None)], 960, true).is_none());
        // 6 GB is fine already
        assert!(low_vram(&[gpu("NVIDIA GeForce RTX 3060 Laptop GPU", Some(6 * G))], 720, false).is_none());
    }

    // read-only: shows what this PC has (cargo test -- --ignored --nocapture)
    #[test]
    #[ignore]
    fn show_gpus_here() {
        for g in gpus() { println!("{} | {} | {:?}", g.name, g.date, g.vram.map(|v| v as f64 / GB)); }
    }
}
