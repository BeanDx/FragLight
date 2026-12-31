// The CS:GO that a recording runs in: started through HLAE, driven over its network console, watched for hangs,
// and quit again with the player's own settings as they were.
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::Memory::{MEM_FREE, MEMORY_BASIC_INFORMATION, VirtualQueryEx};
use windows_sys::Win32::System::Threading::{
    GetProcessIoCounters, GetProcessTimes, IO_COUNTERS, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, FindWindowW, GetClassNameW, GetWindowThreadProcessId, IsHungAppWindow, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETTEXT,
};

use super::super::screen::Screen;
use super::super::{Shot, out_size, stopped};

const PORT: u16 = 2122;

/// Addresses of a 32-bit program, and how much of them has to be free before a pass, bytes. The game keeps a part of what
/// every pass loads and ends with an error when nothing is left: seen on the 23rd pass of a clip with 19 parts
const ADDRESSES: u64 = 1 << 32;
const ROOM: u64 = 256 << 20;
/// A game that is full sooner than this would be full again just as soon: starting it again would not help
const YOUNG: Duration = Duration::from_secs(180);

/// Whether the game should start again before the next pass
fn tired(free: u64, age: Duration) -> bool {
    free < ROOM && age > YOUNG
}

/// Free addresses of a 32-bit program. None: Windows doesn't tell
fn free_addresses(process: HANDLE) -> Option<u64> {
    let (mut at, mut free) = (0u64, 0u64);
    while at < ADDRESSES {
        let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { VirtualQueryEx(process, at as *const _, &mut m, std::mem::size_of_val(&m)) } == 0 { break; }
        let size = (m.RegionSize as u64).min(ADDRESSES - at);
        if size == 0 { break; }
        if m.State == MEM_FREE { free += size; }
        at += size;
    }
    (at > 0).then_some(free)
}

/// Client settings of a recording. Half the volume because the game's own mix clips at full; without
/// engine_no_focus_sleep 0 a window in the background sleeps 50 ms a frame
pub const CLIENT: [(&str, &str); 19] = [
    ("cl_interp_ratio", "2"),
    ("cl_showhelp", "0"),
    ("gameinstructor_enable", "0"),
    ("cl_teamid_overhead_mode", "0"),
    ("cl_disablehtmlmotd", "1"),
    ("spec_show_xray", "0"),
    ("cl_drawhud_force_teamid_overhead", "-1"),
    ("cl_clock_correction", "0"),
    ("cl_mouseenable", "0"),
    ("hud_showtargetid", "0"),
    ("engine_no_focus_sleep", "0"),
    ("fps_max", "0"),
    ("fps_max_menu", "0"),
    ("volume", "0.5"),
    // the weapon hardly swings and sinks while running, as in CS2
    ("cl_bob_lower_amt", "5"),
    ("cl_bobamt_lat", "0.1"),
    ("cl_bobamt_vert", "0.1"),
    ("cl_viewmodel_shift_left_amt", "0.5"),
    ("cl_viewmodel_shift_right_amt", "0.25"),
];
/// Set by the passes, by the game when it loads the map, or by a high quality recording
const ALSO: [&str; 11] = ["viewmodel_presetpos", "cl_righthand", "cl_predict", "cl_spec_mode", "snd_music_selection", "sv_skyname", "mat_picmip", "csm_quality_level", "r_lod", "mat_forceaniso", "mat_software_aa_strength"];
/// The crosshair of the player in the clip takes the place of the user's own
const CROSSHAIR: [&str; 4] = ["cl_crosshair", "cl_fixedcrosshairgap", "cl_show_observer_crosshair", "cl_observed_bot_crosshair"];
const GRAPHICS: [&str; 5] = ["mat_picmip -1", "csm_quality_level 3", "r_lod 0", "mat_forceaniso 16", "mat_software_aa_strength 0"];

pub enum Fail {
    /// the game stands still or is gone, and why: worth one more try
    Hung(String),
    Error(String),
}
impl From<String> for Fail {
    fn from(e: String) -> Fail { Fail::Error(e) }
}
impl From<&str> for Fail {
    fn from(e: &str) -> Fail { Fail::Error(e.into()) }
}
fn hung(e: std::io::Error) -> Fail { Fail::Hung(e.to_string()) }

// ---- settings of the player ----

const FILES: [&str; 3] = ["config.cfg", "video.txt", "videodefaults.txt"];

fn backup_dir() -> PathBuf {
    crate::util::data_dir().join("csgo_settings")
}

/// Settings folder of CS:GO for the account that Steam runs now
fn settings_dir() -> Option<PathBuf> {
    let root = PathBuf::from(crate::steam::steam_root());
    crate::steam::steam_ids().iter().filter_map(|id| id.parse::<u64>().ok()?.checked_sub(76561197960265728)).map(|acc| root.join(format!("userdata/{acc}/730/local/cfg"))).find(|d| d.join("config.cfg").exists())
}

/// Copies the settings aside; the file "of" says where they belong and that they still have to go back
fn backup() -> Result<(), String> {
    restore(true)?;
    let Some(from) = settings_dir() else { return Ok(()) };
    let to = backup_dir();
    let e = |e: std::io::Error| t!("could not back up the CS:GO settings: {e}", e);
    let _ = fs::remove_dir_all(&to);
    fs::create_dir_all(&to).map_err(e)?;
    for f in FILES.iter().filter(|f| from.join(f).exists()) { fs::copy(from.join(f), to.join(f)).map_err(e)?; }
    fs::write(to.join("of"), from.to_string_lossy().as_bytes()).map_err(e)
}

/// Puts the settings back. `late`: the app closed during a recording and the player may have used the game since,
/// so only what a recording changes returns
pub fn restore(late: bool) -> Result<(), String> {
    let dir = backup_dir();
    let Ok(to) = fs::read_to_string(dir.join("of")) else { return Ok(()) };
    for f in FILES {
        let (Ok(old), Ok(now)) = (fs::read(dir.join(f)), fs::read(Path::new(&to).join(f))) else { continue };
        let new = if late { merge(&old, &now) } else { old };
        if new != now { fs::write(Path::new(&to).join(f), new).map_err(|e| t!("could not put the CS:GO settings back, they are in {path}: {e}", path = dir.display(), e))?; }
    }
    let _ = fs::remove_file(dir.join("of"));
    Ok(())
}

/// Name on a settings line: `volume "0.5"` or `"setting.mat_picmip"  "-1"`
fn key(line: &[u8]) -> Option<String> {
    let l = String::from_utf8_lossy(line);
    Some(l.split_whitespace().next()?.trim_matches('"').trim_start_matches("setting.").to_string())
}

fn merge(old: &[u8], now: &[u8]) -> Vec<u8> {
    let lines = |b: &[u8]| b.split_inclusive(|c| *c == b'\n').map(<[u8]>::to_vec).collect::<Vec<_>>();
    let old = lines(old);
    lines(now).into_iter().flat_map(|l| {
        let ours = key(&l).filter(|k| CLIENT.iter().any(|(c, _)| c == k) || ALSO.contains(&k.as_str()) || super::super::VIEWMODEL.contains(&k.as_str()) || CROSSHAIR.iter().any(|c| k.starts_with(c)));
        ours.and_then(|k| old.iter().find(|o| key(o).as_ref() == Some(&k)).cloned()).unwrap_or(l)
    }).collect()
}

// ---- the game ----

pub struct Game {
    pid: u32,
    process: HANDLE,
    log: PathBuf,
    since: Instant,
    /// open as long as the game
    _screen: Screen,
}

fn csgo_pid() -> Option<u32> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE { return None; }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        let mut more = Process32FirstW(snap, &mut e) != 0;
        while more && found.is_none() {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            if String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case("csgo.exe") { found = Some(e.th32ProcessID); }
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// What the error box of a process says. The game shows one behind its own window and waits for a click for ever
fn error_box(pid: u32) -> Option<String> {
    unsafe extern "system" fn child(w: HWND, out: LPARAM) -> i32 {
        let mut b = [0u16; 1024];
        let mut n = 0;
        unsafe {
            if SendMessageTimeoutW(w, WM_GETTEXT, b.len(), b.as_mut_ptr() as isize, SMTO_ABORTIFHUNG, 300, &mut n) != 0 {
                (*(out as *mut Vec<String>)).push(String::from_utf16_lossy(&b[..n.min(b.len())]));
            }
        }
        1
    }
    unsafe extern "system" fn top(w: HWND, find: LPARAM) -> i32 {
        unsafe {
            let find = &mut *(find as *mut (u32, Vec<String>));
            let (mut pid, mut class) = (0, [0u16; 8]);
            GetWindowThreadProcessId(w, &mut pid);
            let n = GetClassNameW(w, class.as_mut_ptr(), class.len() as i32);
            if pid != find.0 || String::from_utf16_lossy(&class[..n.max(0) as usize]) != "#32770" { return 1; }
            find.1.push(String::new());
            EnumChildWindows(w, Some(child), &mut find.1 as *mut Vec<String> as LPARAM);
        }
        0
    }
    let mut find = (pid, Vec::new());
    unsafe { EnumWindows(Some(top), &mut find as *mut (u32, Vec<String>) as LPARAM); }
    // the longest text is the message, the others are buttons
    find.1.into_iter().max_by_key(|t: &String| t.len()).map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn connect() -> std::io::Result<TcpStream> {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], PORT)), Duration::from_secs(5))
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

impl Game {
    /// Starts the game on the map of the shot and waits until it can take commands
    pub fn start(s: &Shot) -> Result<Game, Fail> {
        for i in 0.. {
            stopped()?;
            if !crate::util::process_running("cs2.exe") { break; }
            if i == 60 { return Err(t!("close CS2 first").into()); }
            pause(1000);
        }
        if csgo_pid().is_some() { return Err(t!("close CS:GO first").into()); }
        if !crate::util::process_running("steam.exe") { return Err(t!("start Steam first: CS:GO doesn't run without it").into()); }
        if connect().is_ok() { return Err(t!("port {p} is taken by another program", p = PORT).into()); }
        let hook = s.hlae.with_file_name("AfxHookSource.dll");
        if !hook.exists() { return Err(t!("HLAE has no AfxHookSource.dll, set it up again in Settings").into()); }
        backup()?;

        let log = s.csgo.join("csgo").join("console.log");
        let pos = fs::metadata(&log).map_or(0, |m| m.len());
        let line = format!(
            "-steam -insecure -novid -nomouse -nojoy -console -condebug -windowed -noborder -w {} -h {} -x 0 -y 0 -netconport {PORT} -tickrate 64 \
             +sv_lan 1 +game_type 0 +game_mode 1 +engine_no_focus_sleep 0 +fps_max 0 +map {} -maxplayers_override 16",
            s.width, s.height, s.map
        );
        let screen = Screen::open(out_size((s.width, s.height)));
        let mut cmd = Command::new(&s.hlae);
        cmd.raw_arg(format!("-customLoader -noGui -autoStart -hookDllPath \"{}\" -programPath \"{}\" -cmdLine \"{line}\"", hook.display(), s.csgo.join("csgo.exe").display()));
        cmd.spawn().map_err(|e| t!("couldn't start HLAE: {e}", e))?;
        let end = Instant::now() + Duration::from_secs(60);
        let pid = loop {
            if let Some(p) = csgo_pid() { break p; }
            if Instant::now() > end { let _ = restore(false); return Err(t!("CS:GO did not start").into()); }
            pause(250);
        };
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION, 0, pid) };
        screen.game(pid);
        let g = Game { pid, process, log, since: Instant::now(), _screen: screen };
        match g.prepare(s, pos) {
            Ok(()) => Ok(g),
            Err(e) => { g.quit(matches!(e, Fail::Hung(_))); Err(e) }
        }
    }

    fn prepare(&self, s: &Shot, pos: u64) -> Result<(), Fail> {
        self.wait("GAME_UI_STATE_INGAME", pos, 300, &mut |_| Ok(0))?;
        pause(3000);
        self.con(&["cl_mouseenable 0"], 300)?;
        // closes the team menu, which would cover the HUD
        self.con(&["jointeam 1 1"], 2000)?;
        self.con(&[
            "mirv_streams add baseFx frclean", "mirv_streams edit frclean drawHud 0",
            "mirv_streams add depth frdepth", "mirv_streams edit frdepth captureType depthF", "mirv_streams edit frdepth drawHud 0",
            "mirv_streams add hudBlack frhudb", "mirv_streams add hudWhite frhudw",
            "mirv_streams record screen enabled 0", "mirv_streams record cam enabled 1", "mirv_streams record format tga",
        ], 600)?;
        if s.hq {
            self.con(&["mirv_cvar_unhide_all"], 1500)?;
            self.con(&GRAPHICS, 2000)?;
        }
        Ok(())
    }

    /// Sends commands to the console and waits `ms` for them to be carried out
    pub fn con<S: AsRef<str>>(&self, cmds: &[S], ms: u64) -> Result<(), Fail> {
        let mut c = connect().map_err(hung)?;
        c.set_read_timeout(Some(Duration::from_millis(100))).map_err(hung)?;
        for l in cmds {
            c.write_all(format!("{}\n", l.as_ref()).as_bytes()).map_err(hung)?;
            pause(30);
        }
        // the answers have to be taken away, otherwise the game waits for us
        let (end, mut buf) = (Instant::now() + Duration::from_millis(ms), [0u8; 1 << 14]);
        while Instant::now() < end {
            match c.read(&mut buf) {
                Ok(0) => break,
                Err(e) if !matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => return Err(hung(e)),
                _ => {}
            }
        }
        Ok(())
    }

    /// Length of the console log now, a start for wait() and text()
    pub fn mark(&self) -> u64 {
        fs::metadata(&self.log).map_or(0, |m| m.len())
    }

    pub fn text(&self, pos: u64) -> String {
        let mut b = Vec::new();
        if let Ok(mut f) = fs::File::open(&self.log) {
            let pos = if f.metadata().map_or(0, |m| m.len()) < pos { 0 } else { pos };
            let _ = f.seek(SeekFrom::Start(pos)).and_then(|_| f.read_to_end(&mut b));
        }
        String::from_utf8_lossy(&b).into_owned()
    }

    /// The game is about to run out of addresses
    pub fn full(&self) -> bool {
        let Some(free) = free_addresses(self.process) else { return false };
        log::info!("CS:GO has {} MB of addresses left", free >> 20);
        tired(free, self.since.elapsed())
    }

    fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.process, 0) != WAIT_OBJECT_0 }
    }

    fn frozen(&self) -> bool {
        let class: Vec<u16> = "Valve001\0".encode_utf16().collect();
        unsafe {
            let w = FindWindowW(class.as_ptr(), std::ptr::null());
            let mut pid = 0;
            !w.is_null() && GetWindowThreadProcessId(w, &mut pid) != 0 && pid == self.pid && IsHungAppWindow(w) != 0
        }
    }

    /// Processor time in ms and files read and written in 4 KB
    fn work(&self) -> u64 {
        let ms = |t: FILETIME| (((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64) / 10_000;
        unsafe {
            let (mut t, mut io): ([FILETIME; 4], IO_COUNTERS) = (std::mem::zeroed(), std::mem::zeroed());
            let [a, b, kernel, user] = &mut t;
            GetProcessTimes(self.process, a, b, kernel, user);
            GetProcessIoCounters(self.process, &mut io);
            ms(t[2]) + ms(t[3]) + (io.ReadTransferCount + io.WriteTransferCount) / 4096
        }
    }

    /// Waits for a text in the console. `each` gets the console since `pos` and returns how much work it did.
    /// The game hangs when it shows an error, or when it says nothing and does nothing. A slow computer that is still
    /// loading gets more time
    pub fn wait(&self, what: &str, pos: u64, sec: u64, each: &mut dyn FnMut(&str) -> Result<usize, Fail>) -> Result<String, Fail> {
        let start = Instant::now();
        let (mut size, mut grew, mut fine) = (0, start, start);
        let (mut looked, mut work, mut busy) = (start, self.work(), start);
        loop {
            stopped()?;
            let t = self.text(pos);
            let done = t.contains(what);
            if each(&t)? > 0 || t.len() != size { (size, grew) = (t.len(), Instant::now()); }
            if done { return Ok(t); }
            if !self.frozen() { fine = Instant::now(); }
            if looked.elapsed().as_millis() > 1000 {
                if let Some(e) = error_box(self.pid) {
                    log::warn!("CS:GO shows an error, waiting for {what}: {e}");
                    return Err(Fail::Hung(e));
                }
                let now = self.work();
                if now.saturating_sub(work) as u128 * 20 > looked.elapsed().as_millis() { busy = Instant::now(); }
                (looked, work) = (Instant::now(), now);
            }
            let [grew_s, fine_s, busy_s] = [grew, fine, busy].map(|t| t.elapsed().as_secs());
            if !self.alive() || (busy_s > 12 && grew_s.max(fine_s) > 12) || grew_s.max(fine_s) > 90 || start.elapsed().as_secs() > sec {
                let tail: Vec<&str> = t.lines().rev().filter(|l| !l.trim().is_empty()).take(3).collect();
                log::warn!("CS:GO stands still, waiting for {what} (running {}, window answers {}): {}", self.alive(), !self.frozen(), tail.join(" < "));
                return Err(Fail::Hung(t!("waiting for {what}", what)));
            }
            pause(100);
        }
    }

    /// Quits the game (`kill`: it doesn't answer any more) and puts the player's settings back
    pub fn quit(self, kill: bool) {
        if !kill { let _ = self.con(&["host_framerate 0", "sv_cheats 0", "cl_mouseenable 1", "quit"], 500); }
        unsafe {
            if WaitForSingleObject(self.process, if kill { 0 } else { 30_000 }) != WAIT_OBJECT_0 {
                TerminateProcess(self.process, 1);
                WaitForSingleObject(self.process, 10_000);
            }
            CloseHandle(self.process);
        }
        if let Err(e) = restore(false) { log::error!("{e}"); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shows a message box for a moment
    #[test]
    #[ignore]
    fn an_error_box_is_read() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_OK, MessageBoxW, PostMessageW, WM_CLOSE};
        let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let pid = std::process::id();
        assert_eq!(error_box(pid), None);
        let shown = std::thread::spawn(move || unsafe { MessageBoxW(std::ptr::null_mut(), wide("ED_Alloc: no free edicts").as_ptr(), wide("Engine Error Test").as_ptr(), MB_OK) });
        pause(700);
        let text = error_box(pid);
        unsafe { PostMessageW(FindWindowW(std::ptr::null(), wide("Engine Error Test").as_ptr()), WM_CLOSE, 0, 0); }
        shown.join().unwrap();
        assert_eq!(text.as_deref(), Some("ED_Alloc: no free edicts"));
    }

    #[test]
    fn a_full_game_starts_again() {
        let (old, new) = (Duration::from_secs(600), Duration::from_secs(60));
        assert!(tired(130 << 20, old));
        assert!(!tired(420 << 20, old));
        // it would be as full right after the start
        assert!(!tired(130 << 20, new));
        // a 64-bit program like this one has nearly all of them left
        let own = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() };
        assert!(free_addresses(own).is_some_and(|f| f > ROOM && f <= ADDRESSES));
    }

    #[test]
    fn only_our_settings_return() {
        let old = b"volume \"1\"\r\nsensitivity \"2\"\r\nbind \"w\" \"+forward\"\r\n";
        let now = b"bind \"w\" \"+back\"\r\nvolume \"0.5\"\r\nsensitivity \"3\"\r\ncl_mouseenable \"0\"\r\n";
        assert_eq!(merge(old, now), b"bind \"w\" \"+back\"\r\nvolume \"1\"\r\nsensitivity \"3\"\r\ncl_mouseenable \"0\"\r\n");
        let theirs = b"cl_crosshair_t \"0\"\r\ncl_crosshaircolor \"1\"\r\ncl_crosshairgap \"1\"\r\ncl_fixedcrosshairgap \"3\"\r\n";
        assert_eq!(merge(theirs, b"cl_crosshair_t \"1\"\r\ncl_crosshaircolor \"5\"\r\ncl_crosshairgap \"-2.4\"\r\ncl_fixedcrosshairgap \"9\"\r\n"), theirs);
        assert_eq!(merge(b"\t\"setting.mat_picmip\"\t\t\"0\"\n", b"\t\"setting.mat_picmip\"\t\t\"-1\"\n"), b"\t\"setting.mat_picmip\"\t\t\"0\"\n");
    }
}
