// CS2 started through HLAE with a demo playing: shown by screen.rs, controlled over its console port, with the player's own settings put back afterwards.
use std::ffi::c_void;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess};

use super::super::screen::Screen;
use super::super::{Shot, out_size, stopped};

/// Our cfg files in the game folder start with this
const CFG: &str = "cfcsgo_";

/// Waits, but not after a stop request
pub fn nap(ms: u64) -> Result<(), String> {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        stopped()?;
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() { return Ok(()); }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

fn pids(image: &str) -> Vec<u32> {
    let mut v = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE { return v; }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut e) != 0;
        while more {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            if String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case(image) { v.push(e.th32ProcessID); }
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    v
}

// ---- the game must not outlive the app ----

#[repr(C)]
#[derive(Default)]
struct Limits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    min_set: usize,
    max_set: usize,
    processes: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
    io: [u64; 6],
    memory: [usize; 4],
}
const EXTENDED_LIMITS: i32 = 9;
const KILL_ON_CLOSE: u32 = 0x2000;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(security: *const c_void, name: *const u16) -> *mut c_void;
    fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, size: u32) -> i32;
    fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    fn IsProcessInJob(process: *mut c_void, job: *mut c_void, result: *mut i32) -> i32;
}

/// HLAE and the game it starts. Windows closes both when the app is gone, whatever happened to it
struct Job(*mut c_void);

unsafe impl Send for Job {}

impl Job {
    fn new() -> Result<Job, String> {
        let job = Job(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) });
        let limits = Limits { flags: KILL_ON_CLOSE, ..Default::default() };
        let ok = !job.0.is_null() && unsafe { SetInformationJobObject(job.0, EXTENDED_LIMITS, (&raw const limits).cast(), size_of::<Limits>() as u32) } != 0;
        if ok { Ok(job) } else { Err(std::io::Error::last_os_error().to_string()) }
    }

    fn has(&self, pid: u32) -> bool {
        let mut inside = 0;
        unsafe {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() { return false; }
            IsProcessInJob(p, self.0, &mut inside);
            CloseHandle(p);
        }
        inside != 0
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if !self.0.is_null() { unsafe { CloseHandle(self.0) }; }
    }
}

// ---- the player's settings ----

fn kept() -> PathBuf {
    crate::util::data_dir().join("csgo_cs2_settings")
}

fn accounts() -> PathBuf {
    Path::new(&crate::steam::steam_root()).join("userdata")
}

/// Console variables a recording sets and the game remembers
pub const CVARS: [(&str, &str); 15] = [
    ("engine_no_focus_sleep", "0"), // a game without the focus sleeps between frames
    ("snd_mute_losefocus", "0"),    // and is silent
    ("cl_hud_telemetry_frametime_show", "0"),
    ("cl_hud_telemetry_net_misdelivery_show", "0"),
    ("cl_hud_telemetry_ping_show", "0"),
    ("cl_hud_telemetry_net_quality_graph_show", "0"),
    ("cl_hud_telemetry_serverrecvmargin_graph_show", "0"),
    ("cl_hud_telemetry_net_detailed", "0"),
    ("cl_demo_predict", "0"), // the view of a demo without prediction is exactly 2 ticks behind
    ("cl_trueview_show_status", "0"),
    ("tv_listen_voice_indices", "0"),
    ("tv_listen_voice_indices_h", "0"),
    ("spec_show_xray", "0"),
    ("cl_draw_only_deathnotices", "0"),
    ("cl_show_observer_crosshair", "2"), // everybody's own one, not only of friends
];

/// High video settings
const HIGH: [(&str, &str); 11] = [
    ("shaderquality", "1"),
    ("r_texturefilteringquality", "5"),
    ("msaa_samples", "8"),
    ("r_csgo_cmaa_enable", "0"),
    ("videocfg_shadow_quality", "3"),
    ("videocfg_dynamic_shadows", "1"),
    ("videocfg_texture_detail", "2"),
    ("videocfg_particle_detail", "3"),
    ("videocfg_ao_detail", "3"),
    ("videocfg_hdr_detail", "-1"),
    ("videocfg_fsr_detail", "0"),
];

/// Written by the game along with the size of its window
const WINDOW: [&str; 7] = ["defaultres", "defaultresheight", "fullscreen", "nowindowborder", "coop_fullscreen", "refreshrate_numerator", "refreshrate_denominator"];

/// What was copied aside and what the recording runs with
#[derive(Serialize, Deserialize, Default)]
struct Kept {
    files: Vec<PathBuf>,
    width: u32,
    height: u32,
    hq: bool,
}

/// Remembers the crosshair values that the recording sets, for the case that the app closes before they are back
pub fn lend(values: &serde_json::Map<String, serde_json::Value>) {
    if let Err(e) = fs::write(kept().join("crosshair.json"), serde_json::Value::Object(values.clone()).to_string()) {
        log::warn!("crosshair.json: {e}");
    }
}

/// Name and value of a settings line: `"setting.msaa_samples"  "0"`, `"snd_menumusic_volume$4"  "0.04"`
fn pair(line: &str) -> Option<(&str, &str)> {
    let mut q = line.split('"');
    let (name, value) = (q.nth(1)?, q.nth(1)?);
    Some((name.trim_start_matches("setting.").split('$').next()?, value))
}

/// Settings of now with only those values returned that are still as the recording left them. `lent`: the
/// crosshair of the recording
fn merge(old: &str, now: &str, k: &Kept, lent: &serde_json::Value) -> String {
    let value = |text: &str, name: &str| text.lines().filter_map(pair).find(|p| p.0 == name).map(|p| p.1.to_string());
    let sized = value(now, "defaultres") == Some(k.width.to_string()) && value(now, "defaultresheight") == Some(k.height.to_string());
    let ours = |(name, v): (&str, &str)| {
        k.hq && HIGH.contains(&(name, v)) || sized && WINDOW.contains(&name) || CVARS.contains(&(name, if v == "false" { "0" } else { v })) || lent[name] == v
    };
    now.split_inclusive('\n')
        .filter_map(|l| match pair(l).filter(|p| ours(*p)) {
            // a value the old file doesn't have was the game's default
            Some((name, _)) => old.split_inclusive('\n').find(|o| pair(o).is_some_and(|p| p.0 == name)),
            None => Some(l),
        })
        .collect()
}

/// Copies the CS2 settings of every account; the copy counts once list.json is there
fn keep(dir: &Path, users: &Path, s: &Shot) -> Result<(), String> {
    let err = |e: std::io::Error| t!("could not back up the CS2 settings: {e}", e);
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).map_err(err)?;
    let mut k = Kept { files: Vec::new(), width: s.width, height: s.height, hq: s.hq };
    for u in fs::read_dir(users).map_err(err)?.flatten() {
        for f in fs::read_dir(u.path().join("730/local/cfg")).into_iter().flatten().flatten() {
            if f.path().is_file() && f.file_name().to_string_lossy().starts_with("cs2_") {
                fs::copy(f.path(), dir.join(k.files.len().to_string())).map_err(err)?;
                k.files.push(f.path());
            }
        }
    }
    let tmp = dir.join("list.tmp");
    fs::write(&tmp, serde_json::to_string(&k).map_err(|e| e.to_string())?).map_err(err)?;
    fs::rename(tmp, dir.join("list.json")).map_err(err)
}

/// Puts the settings back; the copy stays if something could not be written. `late`: the app closed during
/// the recording and the player may have used the game since, so only what the recording changed returns
fn put_back(dir: &Path, late: bool) {
    if !dir.exists() { return; }
    let k: Kept = fs::read_to_string(dir.join("list.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let lent = fs::read_to_string(dir.join("crosshair.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut ok = true;
    for (i, f) in k.files.iter().enumerate() {
        let Ok(old) = fs::read(dir.join(i.to_string())) else { continue };
        let now = fs::read(f).ok();
        let new = match &now {
            Some(now) if late => merge(&String::from_utf8_lossy(&old), &String::from_utf8_lossy(now), &k, &lent).into_bytes(),
            _ => old,
        };
        if now.as_ref() != Some(&new) {
            log::info!("{}: put back", f.display());
            if let Err(e) = fs::write(f, new) {
                log::warn!("{}: {e}", f.display());
                ok = false;
            }
        }
    }
    if ok { let _ = fs::remove_dir_all(dir); }
}

/// Settings left over from a recording that the app didn't get to finish. Call on app start
pub fn recover() {
    if kept().exists() && pids("cs2.exe").is_empty() { put_back(&kept(), true); }
}

fn with_settings(text: &str, set: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    for (name, v) in set {
        let q = format!("\"setting.{name}\"");
        let new = format!("\t{q}\t\t\"{v}\"");
        match lines.iter().position(|l| l.trim_start().starts_with(&q)) {
            Some(i) => lines[i] = new,
            None => {
                let end = lines.iter().rposition(|l| l.trim() == "}").unwrap_or(lines.len());
                lines.insert(end, new);
            }
        }
    }
    lines.join("\n") + "\n"
}

/// High video settings for the account that is signed in to Steam now
fn high_settings() -> Result<(), String> {
    let id = crate::steam::reg(r"HKCU\Software\Valve\Steam\ActiveProcess", "ActiveUser").and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok()).unwrap_or(0);
    let f = accounts().join(id.to_string()).join("730/local/cfg/cs2_video.txt");
    let text = fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
    fs::write(&f, with_settings(&text, &HIGH)).map_err(|e| format!("{}: {e}", f.display()))
}

// ---- the game ----

/// Whether the demo opened last has loaded, by the console output. A seek before the game has the classes of the
/// demo ends it with "CopyNewEntity: invalid class index"
fn loaded(log: &str) -> bool {
    let after = |s: &str, what: &str| s.rfind(what).map(|i| i + what.len());
    let Some(i) = after(log, "playing demo from") else { return false };
    let demo = &log[i..];
    after(demo, "Host activate: Playing Demo").is_some_and(|i| demo[i..].contains("ProcessClassInfo"))
}

pub struct Game {
    cfg: PathBuf,
    cs2: PathBuf,
    started: SystemTime,
    /// folder of the recordings
    pub raw: PathBuf,
    /// no HUD in the pictures, not even the radar
    pub bare: bool,
    /// frames per second of the video
    pub fps: usize,
    /// tick at which the match of the demo is over
    pub over: Option<i64>,
    /// the winners were on the screen. They stay there after a jump back in the demo, until it is opened again
    pub ended: bool,
    demo: String,
    pid: u32,
    con: Option<TcpStream>,
    log: Arc<Mutex<Vec<u8>>>,
    screen: Screen,
    job: Option<Job>,
}

impl Game {
    /// Starts the game and returns when the demo plays. `on`: 0 the game is starting, 1 the demo is loading
    pub fn start(s: &Shot, on: &dyn Fn(u64)) -> Result<Game, String> {
        if !pids("cs2.exe").is_empty() || !pids("csgo.exe").is_empty() {
            return Err(t!("close CS2 and CS:GO first: the clip is recorded in both games").into());
        }
        on(0);
        let cfg = s.cs2.ancestors().nth(3).ok_or(t!("invalid cs2.exe path"))?.join("csgo").join("cfg");
        let hook = crate::rec::pov::prepare(s.hlae.parent().ok_or(t!("invalid HLAE path"))?)?;
        put_back(&kept(), true);
        let mut g = Game {
            cfg,
            cs2: s.cs2.clone(),
            started: SystemTime::now(),
            raw: PathBuf::new(), bare: false, fps: super::FPS as usize, over: None, ended: false, demo: s.demo.replace('\\', "/"),
            pid: 0,
            con: None,
            log: Default::default(),
            screen: Screen::open(out_size((s.width, s.height))),
            job: None,
        };
        g.clean();
        keep(&kept(), &accounts(), s)?;
        // from here on dropping `g` closes the game and puts everything back
        if s.hq { high_settings()?; }
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let demo = g.demo.clone();
        let line = format!(
            "-steam -insecure -novid -console -windowed -noborder -width {} -height {} -netconport {port} +playdemo \"{demo}\"",
            s.width, s.height
        );
        let mut cmd = Command::new(&s.hlae);
        cmd.args(["-customLoader", "-noGui", "-autoStart", "-hookDllPath"]).arg(hook).arg("-programPath").arg(&s.cs2).arg("-cmdLine").arg(line);
        let job = Job::new()?;
        let child = cmd.spawn().map_err(|e| format!("{}: {e}", t!("couldn't start HLAE")))?;
        if unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle()) } == 0 {
            log::warn!("HLAE is not tied to the app: {}", std::io::Error::last_os_error());
        }
        let t = Instant::now();
        while g.pid == 0 {
            nap(200)?;
            g.pid = pids("cs2.exe").into_iter().find(|p| job.has(*p)).unwrap_or(0);
            if t.elapsed().as_secs() > 60 { return Err(t!("CS2 didn't start").into()); }
        }
        g.job = Some(job);
        g.screen.game(g.pid);
        g.connect(port)?;
        on(1);
        g.load(&demo, 0)?;
        Ok(g)
    }

    /// Whether this is the demo that the game has open
    pub fn plays(&self, demo: &str) -> bool {
        self.demo == demo.replace('\\', "/")
    }

    /// Opens the demo again in the running game
    pub fn again(&mut self) -> Result<(), String> {
        let t = Instant::now();
        let (demo, mark) = (self.demo.clone(), self.mark());
        self.ask(&format!("playdemo \"{demo}\""), 100)?;
        self.load(&demo, mark)?;
        self.run("again", &["sv_cheats 1".into(), "demo_pause".into()])?;
        self.ended = false;
        log::info!("cs2: demo opened again in {:.1} s", t.elapsed().as_secs_f64());
        Ok(())
    }

    fn alive(&self) -> Result<(), String> {
        stopped()?;
        if pids("cs2.exe").contains(&self.pid) { return Ok(()); }
        let why = crate::rec::crash::reason(self.started, &self.cs2).map(|c| c.full);
        Err(why.unwrap_or_else(|| t!("CS2 closed by itself during the recording").into()))
    }

    fn connect(&mut self, port: u16) -> Result<(), String> {
        let t = Instant::now();
        let mut s = loop {
            if let Ok(s) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(1)) { break s; }
            self.alive()?;
            if t.elapsed().as_secs() > 120 { return Err(t!("CS2 started but its console doesn't answer").into()); }
            nap(500)?;
        };
        self.con = Some(s.try_clone().map_err(|e| e.to_string())?);
        let log = self.log.clone();
        // ends when the game closes the connection
        std::thread::spawn(move || {
            let mut b = [0u8; 65536];
            while let Ok(n @ 1..) = s.read(&mut b) { log.lock().unwrap().extend(&b[..n]); }
        });
        Ok(())
    }

    /// Waits for the demo that was opened after `mark`
    fn load(&mut self, demo: &str, mark: usize) -> Result<(), String> {
        for (n, v) in &CVARS[..2] { self.ask(&format!("{n} {v}"), 100)?; }
        let (mut t, mut again) = (Instant::now(), 0);
        while !loaded(&self.since(mark)) {
            // the game knows the length of the demo long before the map is there
            let opened = self.ask("demo_info", 500)?.contains("playback_ticks");
            self.alive()?;
            let secs = t.elapsed().as_secs();
            if opened && secs > 180 {
                log::warn!("cs2: the console didn't say that the demo is loaded");
                break;
            }
            if !opened && secs > 45 {
                again += 1;
                if again > 2 { return Err(t!("CS2 didn't open the demo").into()); }
                self.ask(&format!("playdemo \"{demo}\""), 100)?;
                t = Instant::now();
            }
        }
        nap(2000)
    }

    /// Length of the console output so far: a mark for `since`
    pub fn mark(&self) -> usize {
        self.log.lock().unwrap().len()
    }

    pub fn since(&self, mark: usize) -> String {
        String::from_utf8_lossy(&self.log.lock().unwrap()[mark..]).into_owned()
    }

    /// Runs a console command and returns what the console said within `ms`
    pub fn ask(&mut self, cmd: &str, ms: u64) -> Result<String, String> {
        let m = self.mark();
        if self.con.as_mut().is_none_or(|c| c.write_all(format!("{cmd}\n").as_bytes()).is_err()) { self.alive()?; }
        nap(ms)?;
        Ok(self.since(m))
    }

    /// Values of the console variables that this version of the game has
    pub fn values(&mut self, names: &[&str]) -> Result<Vec<(String, String)>, String> {
        let run = self.cfg("v", &names.iter().map(|n| n.to_string()).collect::<Vec<_>>())?;
        let said = self.ask(&run, 600)?;
        let value = |n: &str| said.lines().find_map(|l| l.trim().strip_prefix(n)?.trim_start().strip_prefix('=')?.split_whitespace().next().map(|v| v.trim_matches('"').to_string()));
        Ok(names.iter().filter_map(|n| Some((n.to_string(), value(n)?))).collect())
    }

    /// Runs a list of commands
    pub fn run(&mut self, name: &str, lines: &[String]) -> Result<(), String> {
        let run = self.cfg(name, lines)?;
        self.ask(&run, 500).map(|_| ())
    }

    /// Writes a cfg and returns the command that runs it
    pub fn cfg(&self, name: &str, lines: &[String]) -> Result<String, String> {
        let f = self.cfg.join(format!("{CFG}{name}.cfg"));
        fs::write(&f, lines.join("\n") + "\n").map_err(|e| format!("{}: {e}", f.display()))?;
        Ok(format!("exec {CFG}{name}"))
    }

    /// Waits until the console has said after the mark what `is` looks for
    pub fn wait(&self, mark: usize, is: &dyn Fn(&str) -> bool, secs: u64, on: &dyn Fn()) -> Result<bool, String> {
        let t = Instant::now();
        while !is(&self.since(mark)) {
            if t.elapsed().as_secs() > secs { return Ok(false); }
            self.alive()?;
            on();
            nap(300)?;
        }
        Ok(true)
    }

    /// What the console says when a cfg of ours starts
    pub fn ran(name: &str) -> String {
        format!("execing {CFG}{name}")
    }

    fn clean(&self) {
        for f in fs::read_dir(&self.cfg).into_iter().flatten().flatten() {
            let n = f.file_name().to_string_lossy().into_owned();
            if n.starts_with(CFG) && n.ends_with(".cfg") { let _ = fs::remove_file(f.path()); }
        }
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        let there = |pid| pid != 0 && pids("cs2.exe").contains(&pid);
        if let Some(c) = &mut self.con { let _ = c.write_all(b"quit\n"); }
        let t = Instant::now();
        while self.con.is_some() && there(self.pid) && t.elapsed().as_secs() < 20 { std::thread::sleep(Duration::from_millis(200)); }
        if there(self.pid) {
            unsafe {
                let p = OpenProcess(PROCESS_TERMINATE, 0, self.pid);
                if !p.is_null() {
                    TerminateProcess(p, 1);
                    CloseHandle(p);
                }
            }
        }
        // closes whatever is left of what we started
        drop(self.job.take());
        // Steam writes the settings of a closed game back a moment later
        std::thread::sleep(Duration::from_millis(1500));
        self.clean();
        put_back(&kept(), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_demo_is_loaded_when_its_classes_are_there() {
        let menu = "CNetworkGameClient::ProcessClassInfo: create on client true\n";
        let opening = format!("{menu}playing demo from 'a.dem'\nplayback_ticks: 124264\n");
        let there = format!("{opening}Host activate: Playing Demo (a.dem)\n");
        assert!(!loaded(menu) && !loaded(&opening) && !loaded(&there));
        let ready = format!("{there}{menu}");
        assert!(loaded(&ready));
        assert!(!loaded(&format!("{ready}playing demo from 'b.dem'\n")));
    }

    #[test]
    fn video_settings_are_replaced_or_added() {
        let t = "\"video.cfg\"\n{\n\t\"setting.msaa_samples\"\t\t\"0\"\n\t\"setting.x\"\t\t\"7\"\n}\n";
        let r = with_settings(t, &[("msaa_samples", "8"), ("shaderquality", "1")]);
        assert_eq!(r, "\"video.cfg\"\n{\n\t\"setting.msaa_samples\"\t\t\"8\"\n\t\"setting.x\"\t\t\"7\"\n\t\"setting.shaderquality\"\t\t\"1\"\n}\n");
    }

    fn shot(hq: bool) -> Shot {
        let p = PathBuf::new;
        Shot { demo: String::new(), steamid: String::new(), map: String::new(), from: 0, to: 0, fps: 60, frames: 0, kills: vec![], mode: Default::default(), play: Default::default(), windows: vec![], width: 960, height: 720, hq, blur: 0.0, dir: p(), cs2: p(), csgo: p(), hlae: p(), ffmpeg: p() }
    }

    #[test]
    fn settings_come_back() {
        let root = std::env::temp_dir().join("fl_csgo_settings_test");
        let _ = fs::remove_dir_all(&root);
        let cfg = root.join("userdata/42/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("cs2_video.txt"), "mine").unwrap();
        fs::write(cfg.join("cs2_user.vcfg"), "volume").unwrap();
        fs::write(cfg.join("config.cfg"), "csgo").unwrap();
        let copy = root.join("copy");
        keep(&copy, &root.join("userdata"), &shot(false)).unwrap();
        fs::write(cfg.join("cs2_video.txt"), "high").unwrap();
        fs::remove_file(cfg.join("cs2_user.vcfg")).unwrap();
        fs::write(cfg.join("config.cfg"), "changed").unwrap();
        put_back(&copy, false);
        let read = |n: &str| fs::read_to_string(cfg.join(n)).unwrap();
        assert_eq!((read("cs2_video.txt"), read("cs2_user.vcfg"), read("config.cfg")), ("mine".into(), "volume".into(), "changed".into()));
        assert!(!copy.exists());
        // a copy that was cut off doesn't count
        fs::create_dir_all(&copy).unwrap();
        fs::write(copy.join("0"), "half").unwrap();
        put_back(&copy, true);
        assert_eq!(read("cs2_video.txt"), "mine");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn late_return_keeps_what_the_player_changed_since() {
        let root = std::env::temp_dir().join("fl_csgo_late_test");
        let _ = fs::remove_dir_all(&root);
        let cfg = root.join("userdata/42/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        let (video, vars) = (cfg.join("cs2_video.txt"), cfg.join("cs2_machine_convars.vcfg"));
        let v = |res: &str, h: &str, msaa: &str, shadow: &str| format!("{{\n\t\"setting.defaultres\"\t\t\"{res}\"\n\t\"setting.defaultresheight\"\t\t\"{h}\"\n\t\"setting.msaa_samples\"\t\t\"{msaa}\"\n\t\"setting.videocfg_shadow_quality\"\t\t\"{shadow}\"\n}}\n");
        let c = |ping: &str, volume: &str, more: &str| format!("{{\n\t\"cl_hud_telemetry_ping_show\"\t\t\"{ping}\"\n{more}\t\"volume\"\t\t\"{volume}\"\n}}\n");
        fs::write(&video, v("640", "480", "0", "2")).unwrap();
        fs::write(&vars, c("1", "0.9", "")).unwrap();
        let copy = root.join("copy");
        keep(&copy, &root.join("userdata"), &shot(true)).unwrap();
        // left by the recording: window size, msaa, ping, one variable more; changed by the player: shadows, volume
        fs::write(&video, v("960", "720", "8", "1")).unwrap();
        fs::write(&vars, c("0", "0.3", "\t\"cl_demo_predict\"\t\t\"false\"\n")).unwrap();
        put_back(&copy, true);
        assert_eq!(fs::read_to_string(&video).unwrap(), v("640", "480", "0", "1"));
        assert_eq!(fs::read_to_string(&vars).unwrap(), c("1", "0.3", ""));
        // the player's own resolution since then stays
        let k = Kept { width: 960, height: 720, hq: true, ..Default::default() };
        let lent = serde_json::json!({ "cl_crosshair_gap": "7", "cl_crosshair_length": "3" });
        assert_eq!(merge(&v("640", "480", "0", "2"), &v("1280", "960", "4", "3"), &k, &lent), v("1280", "960", "4", "2"));
        // the length was changed by the player since
        let c = |gap: &str, length: &str| format!("\t\"cl_crosshair_gap\"\t\t\"{gap}\"\n\t\"cl_crosshair_length\"\t\t\"{length}\"\n");
        assert_eq!(merge(&c("1", "2"), &c("7", "5"), &k, &lent), c("1", "5"));
        fs::remove_dir_all(&root).unwrap();
    }
}
