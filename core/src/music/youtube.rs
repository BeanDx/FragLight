//! Sound of a track from YouTube through yt-dlp: the program itself (fetched from its GitHub release on first
//! use and kept fresh), the search, choosing the right video and downloading its sound.
//! Nothing here signs in, uses cookies or gets around a refusal: if YouTube says no, that's the answer.
//!
//! <data>/music/tools: yt-dlp_<version>.exe, yt-dlp.json, cache and tmp; <data>/music/audio: songs and index.json
use super::library::{core_words, extra_words, has_artist, kind_fits, kinds_in, length_gap, normalize, save_json, silent, tags, title_gap, variant_words};
use super::{Audio, Fail, From, Step, Track, dir};
use crate::util::{no_window, now_ms};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::{Duration, Instant};

const RELEASES: &str = "https://github.com/yt-dlp/yt-dlp/releases";
const PROGRAM: &str = "yt-dlp.exe";
const AGENT: &str = "FragLight";
const HOUR: u64 = 3_600_000;
/// A newer yt-dlp is looked for this often; a failure that smells of an old one doesn't wait for it
const CHECK_EVERY: u64 = 72 * HOUR;
/// How often stop is looked at
const TICK: Duration = Duration::from_millis(50);
const MAX_SECS: u32 = 20 * 60;
const MAX_MB: u32 = 60;
/// Videos tried before giving up, and results asked for in one search
const TRIES: usize = 3;
const RESULTS: usize = 10;

/// What went wrong, in more detail than the user needs: it decides whether to try another video or a newer yt-dlp
#[derive(Debug, Clone, PartialEq)]
enum Bad {
    Offline,
    Refused,
    Stopped,
    /// this video can't be had, another one may
    Gone(String),
    Tool(String),
    Other(String),
}

impl std::convert::From<Bad> for Fail {
    fn from(b: Bad) -> Fail {
        match b {
            Bad::Offline => Fail::Offline,
            Bad::Refused => Fail::Refused,
            Bad::Stopped => Fail::Stopped,
            Bad::Tool(e) => Fail::Tool(e),
            Bad::Gone(e) | Bad::Other(e) => Fail::Other(e),
        }
    }
}

fn stopped(stop: &AtomicBool) -> Result<(), Bad> {
    if stop.load(Ordering::Relaxed) { Err(Bad::Stopped) } else { Ok(()) }
}

fn lock<'a>(m: &'a Mutex<()>, stop: &AtomicBool) -> Result<MutexGuard<'a, ()>, Bad> {
    loop {
        match m.try_lock() {
            Ok(g) => return Ok(g),
            Err(TryLockError::Poisoned(p)) => return Ok(p.into_inner()),
            Err(TryLockError::WouldBlock) => { stopped(stop)?; std::thread::sleep(TICK); }
        }
    }
}

// ---------- temporary folders ----------

fn tools() -> PathBuf {
    dir().join("tools")
}

/// Folder for one run of the program, gone afterwards whatever happens. The program unpacks itself into it (30 MB,
/// which stay behind when it's killed), and a half-downloaded song never leaves it.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Result<Temp, Bad> {
        static N: AtomicU32 = AtomicU32::new(0);
        sweep();
        let d = tools().join("tmp").join(format!("{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).map_err(|e| Bad::Other(format!("{}: {e}", d.display())))?;
        Ok(Temp(d))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        // files of a process that was just killed stay locked for a moment
        for _ in 0..20 {
            if fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() { return; }
            std::thread::sleep(TICK);
        }
    }
}

/// What a crash left behind, once per run of the app
fn sweep() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        for e in fs::read_dir(tools().join("tmp")).into_iter().flatten().flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t > Duration::from_secs(3600));
            if old { let _ = fs::remove_dir_all(e.path()); }
        }
    });
}

// ---------- running ----------

/// The program starts a copy of itself and node: the job ends all of them together, also when the app itself dies
#[cfg(windows)]
mod job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;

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
    }

    pub struct Job(*mut c_void);

    impl Job {
        pub fn new(child: &std::process::Child) -> Option<Job> {
            unsafe {
                let job = Job(CreateJobObjectW(std::ptr::null(), std::ptr::null()));
                if job.0.is_null() { return None; }
                let limits = Limits { flags: KILL_ON_CLOSE, ..Default::default() };
                let ok = SetInformationJobObject(job.0, EXTENDED_LIMITS, (&raw const limits).cast(), size_of::<Limits>() as u32) != 0
                    && AssignProcessToJobObject(job.0, child.as_raw_handle()) != 0;
                ok.then_some(job)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            if !self.0.is_null() { unsafe { CloseHandle(self.0) }; }
        }
    }
}
#[cfg(not(windows))]
mod job {
    pub struct Job;
    impl Job {
        pub fn new(_: &std::process::Child) -> Option<Job> { None }
    }
}

struct Out {
    ok: bool,
    /// lines of both outputs
    text: Vec<String>,
}

/// Runs to the end, or until stop or `quiet` without a single line. `on` gets every line as it comes.
fn run(cmd: &mut Command, quiet: Duration, on: &mut dyn FnMut(&str), stop: &AtomicBool) -> Result<Out, Bad> {
    stopped(stop)?;
    no_window(cmd);
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()
        .map_err(|e| Bad::Tool(t!("yt-dlp doesn't start: {e}. An antivirus may be blocking it, add this folder to its exclusions: {path}", e, path = tools().display())))?;
    let job = job::Job::new(&child);
    let (tx, rx) = mpsc::channel();
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [child.stdout.take().map(|p| Box::new(p) as _), child.stderr.take().map(|p| Box::new(p) as _)];
    for pipe in pipes.into_iter().flatten() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(pipe);
            let mut line = Vec::new();
            while r.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                if tx.send(String::from_utf8_lossy(&line).trim_end().to_string()).is_err() { break; }
                line.clear();
            }
        });
    }
    drop(tx);
    let mut text = Vec::new();
    let mut last = Instant::now();
    let end = loop {
        match rx.recv_timeout(TICK) {
            Ok(l) => { last = Instant::now(); on(&l); text.push(l); }
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
            Err(RecvTimeoutError::Timeout) => {}
        }
        if stop.load(Ordering::Relaxed) { break Err(Bad::Stopped); }
        // the program gives up on a dead connection by itself, this is for when it hangs
        if last.elapsed() > quiet { break Err(Bad::Offline); }
    };
    if let Err(e) = end {
        #[cfg(windows)]
        if job.is_none() {
            let mut kill = Command::new("taskkill");
            kill.args(["/F", "/T", "/PID", &child.id().to_string()]);
            no_window(&mut kill);
            let _ = kill.output();
        }
        drop(job);
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    let ok = child.wait().is_ok_and(|s| s.success());
    drop(job);
    Ok(Out { ok, text })
}

/// Work that can't be interrupted (a network call) in its own thread, so that stop answers at once
fn away<T: Send + 'static>(stop: &AtomicBool, f: impl FnOnce() -> T + Send + 'static) -> Result<T, Bad> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(f()); });
    loop {
        match rx.recv_timeout(TICK) {
            Ok(v) => return Ok(v),
            Err(RecvTimeoutError::Timeout) => stopped(stop)?,
            Err(RecvTimeoutError::Disconnected) => return Err(Bad::Other("network thread died".into())),
        }
    }
}

// ---------- the program ----------

/// yt-dlp.json
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
struct Tool {
    version: String,
    sha256: String,
    size: u64,
    /// when to look for a newer one, ms
    next: u64,
    /// when it was last looked for because of a failure
    urgent: u64,
}

impl Tool {
    /// The version is in the name: a new one never touches the file another search is running right now
    fn path(&self) -> PathBuf {
        tools().join(format!("yt-dlp_{}.exe", self.version))
    }
    fn load() -> Option<Tool> {
        let t: Tool = serde_json::from_slice(&fs::read(tools().join("yt-dlp.json")).ok()?).ok()?;
        // an antivirus may have taken the file away or emptied it
        (good_tag(&t.version) && fs::metadata(t.path()).is_ok_and(|m| m.len() == t.size)).then_some(t)
    }
    fn save(&self) -> Result<(), Bad> {
        save_json(&tools().join("yt-dlp.json"), self).map_err(|e| Bad::Tool(format!("{}: {e}", tools().display())))
    }
}

/// The tag becomes a part of a path and of an address
fn good_tag(t: &str) -> bool {
    !t.is_empty() && t.len() < 40 && t.starts_with(|c: char| c.is_ascii_digit()) && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') && !t.contains("..")
}

fn web(e: ureq::Error) -> Bad {
    match e {
        ureq::Error::StatusCode(code) => Bad::Tool(t!("GitHub answered {code} instead of yt-dlp", code)),
        ureq::Error::Io(_) | ureq::Error::Timeout(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::ConnectProxyFailed(_) => Bad::Offline,
        e => Bad::Tool(e.to_string()),
    }
}

fn http(redirects: u32, secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder().max_redirects(redirects).user_agent(AGENT)
        .timeout_connect(Some(Duration::from_secs(10))).timeout_recv_response(Some(Duration::from_secs(15))).timeout_global(Some(Duration::from_secs(secs)))
        .build().into()
}

/// Tag of the newest release, from where releases/latest leads: the GitHub API has a small limit per address
fn newest(stop: &AtomicBool) -> Result<String, Bad> {
    away(stop, || {
        let r = http(0, 20).get(format!("{RELEASES}/latest")).call().map_err(web)?;
        let to = r.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or_default();
        let tag = to.rsplit('/').next().unwrap_or_default().to_string();
        if to.contains("/yt-dlp/releases/tag/") && good_tag(&tag) { Ok(tag) } else { Err(Bad::Tool(t!("no yt-dlp release found on GitHub").into())) }
    })?
}

/// "<hash>  <file>" lines
fn hash_of(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, name) = l.trim().split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == file && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| hash.to_lowercase())
    })
}

/// Saves a file and returns its hash and size. The thread that writes cleans up after itself when stopped:
/// until its read returns, nobody else can delete the file.
fn save(url: String, to: PathBuf, on: &dyn Fn(Step), stop: &AtomicBool) -> Result<(String, u64), Bad> {
    enum Msg { Part(u64, u64), End(Result<(String, u64), Bad>) }
    let (tx, rx) = mpsc::channel();
    let quit = Arc::new(AtomicBool::new(false));
    let quit2 = quit.clone();
    std::thread::spawn(move || {
        let get = || -> Result<(String, u64), Bad> {
            let disk = |e: std::io::Error| Bad::Tool(format!("{}: {e}", to.display()));
            let mut r = http(5, 900).get(&url).call().map_err(web)?;
            let total = r.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
            let mut body = r.body_mut().with_config().limit(200 << 20).reader();
            let mut f = fs::File::create(&to).map_err(disk)?;
            let (mut buf, mut done, mut sha) = (vec![0u8; 1 << 16], 0u64, Sha256::new());
            loop {
                if quit2.load(Ordering::Relaxed) { return Err(Bad::Stopped); }
                let n = body.read(&mut buf).map_err(|_| Bad::Offline)?;
                if n == 0 { break; }
                f.write_all(&buf[..n]).map_err(disk)?;
                sha.update(&buf[..n]);
                done += n as u64;
                let _ = tx.send(Msg::Part(done, total));
            }
            Ok((sha.finalize().iter().map(|b| format!("{b:02x}")).collect(), done))
        };
        let end = get();
        if end.is_err() {
            let _ = fs::remove_file(&to);
            if let (true, Some(d)) = (quit2.load(Ordering::Relaxed), to.parent()) { let _ = fs::remove_dir_all(d); }
        }
        let _ = tx.send(Msg::End(end));
    });
    let mut shown = 0;
    loop {
        match rx.recv_timeout(TICK) {
            Ok(Msg::Part(done, total)) => if done - shown > 200_000 {
                shown = done;
                on(Step::Tool(done as f64 / 1048576.0, total as f64 / 1048576.0));
            },
            Ok(Msg::End(r)) => return r,
            Err(RecvTimeoutError::Disconnected) => return Err(Bad::Offline),
            Err(RecvTimeoutError::Timeout) => {}
        }
        if stop.load(Ordering::Relaxed) { quit.store(true, Ordering::Relaxed); return Err(Bad::Stopped); }
    }
}

fn starts(exe: &Path, tmp: &Path, stop: &AtomicBool) -> Result<bool, Bad> {
    let mut cmd = Command::new(exe);
    cmd.args(["--ignore-config", "--version"]).env("TEMP", tmp).env("TMP", tmp);
    let o = run(&mut cmd, Duration::from_secs(60), &mut |_| {}, stop)?;
    Ok(o.ok && o.text.iter().any(|l| l.starts_with(|c: char| c.is_ascii_digit())))
}

/// Downloads the release, and only when it's whole and starts makes it the current one
fn install(tag: &str, on: &dyn Fn(Step), stop: &AtomicBool) -> Result<Tool, Bad> {
    on(Step::Tool(0.0, 0.0));
    let sums_url = format!("{RELEASES}/download/{tag}/SHA2-256SUMS");
    let sums = away(stop, move || http(5, 30).get(&sums_url).call().map_err(web)?.body_mut().read_to_string().map_err(web))??;
    let want = hash_of(&sums, PROGRAM).ok_or_else(|| Bad::Tool(t!("no yt-dlp release found on GitHub").into()))?;
    let tmp = Temp::new()?;
    let new = tmp.0.join(PROGRAM);
    let (sha256, size) = save(format!("{RELEASES}/download/{tag}/{PROGRAM}"), new.clone(), on, stop)?;
    if sha256 != want { return Err(Bad::Tool(t!("yt-dlp was damaged on the way, try again").into())); }
    if !starts(&new, &tmp.0, stop)? {
        return Err(Bad::Tool(t!("yt-dlp downloaded but doesn't start. An antivirus may be blocking it, add this folder to its exclusions: {path}", path = tools().display())));
    }
    let tool = Tool { version: tag.into(), sha256, size, next: now_ms() + CHECK_EVERY, urgent: 0 };
    // an antivirus holds a new program for a moment
    let mut moved = fs::rename(&new, tool.path());
    for _ in 0..20 {
        if moved.is_ok() { break; }
        stopped(stop)?;
        std::thread::sleep(TICK * 2);
        moved = fs::rename(&new, tool.path());
    }
    moved.map_err(|e| Bad::Tool(format!("{}: {e}", tool.path().display())))?;
    tool.save()?;
    // older ones; Windows keeps the one that is running, the next update takes it
    for e in fs::read_dir(tools()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("yt-dlp_") && e.path() != tool.path() { let _ = fs::remove_file(e.path()); }
    }
    Ok(tool)
}

/// The program, ready to run. `failed`: this version has just failed as an outdated one does.
/// Whatever happens to an update, the copy that is there stays in use.
fn ready(failed: Option<&str>, on: &dyn Fn(Step), stop: &AtomicBool) -> Result<Tool, Bad> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = lock(&ONE, stop)?;
    let Some(mut have) = Tool::load() else { return install(&newest(stop)?, on, stop) };
    let now = now_ms();
    let due = match failed {
        // somebody else has already updated it
        Some(v) if v != have.version => false,
        Some(_) => !(have.urgent..have.urgent + HOUR).contains(&now),
        // the clock may have been set back
        None => now >= have.next || have.next > now + CHECK_EVERY * 2,
    };
    if !due { return Ok(have); }
    let new = newest(stop).and_then(|tag| if tag == have.version { Ok(None) } else { install(&tag, on, stop).map(Some) });
    let next = match new {
        Ok(Some(t)) => {
            let t = Tool { urgent: if failed.is_some() { now } else { 0 }, ..t };
            let _ = t.save();
            return Ok(t);
        }
        Err(Bad::Stopped) => return Err(Bad::Stopped),
        Ok(None) => now + CHECK_EVERY,
        Err(_) => now + HOUR,
    };
    have.next = next;
    if failed.is_some() { have.urgent = now; }
    let _ = have.save();
    Ok(have)
}

/// node.exe that yt-dlp can use for YouTube's scripts: it needs a full path and version 22 or newer
fn node() -> Option<&'static Path> {
    static NODE: OnceLock<Option<PathBuf>> = OnceLock::new();
    NODE.get_or_init(|| {
        let program = PathBuf::from(crate::node::exe().get_program());
        let path = if program.is_absolute() { program } else {
            let name = program.with_extension("exe");
            std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&name)).find(|p| p.is_file())?
        };
        let mut cmd = Command::new(&path);
        cmd.arg("--version");
        no_window(&mut cmd);
        let out = cmd.output().ok()?;
        let major: u32 = String::from_utf8_lossy(&out.stdout).trim().trim_start_matches('v').split('.').next()?.parse().ok()?;
        (major >= 22).then_some(path)
    }).as_deref()
}

fn command(tool: &Tool, tmp: &Temp) -> Command {
    let mut cmd = Command::new(tool.path());
    cmd.args(["--ignore-config", "--no-plugin-dirs", "--encoding", "utf-8", "--color", "never", "--no-playlist", "--xff", "never"])
        .args(["--socket-timeout", "15", "--retries", "2", "--extractor-retries", "1", "--file-access-retries", "3"])
        .arg("--cache-dir").arg(tools().join("cache"))
        .env("PYTHONIOENCODING", "utf-8").env("TEMP", &tmp.0).env("TMP", &tmp.0).current_dir(&tmp.0);
    if let Some(n) = node() {
        let mut a = std::ffi::OsString::from("node:");
        a.push(n);
        cmd.arg("--js-runtimes").arg(a);
    }
    cmd
}

// ---------- errors ----------

/// The last line that says something, without the advice for people who run yt-dlp by hand
fn last_line(text: &[String]) -> String {
    let useful = |l: &&String| !l.trim().is_empty() && !l.starts_with("FL ") && !l.starts_with('{');
    let l = text.iter().rev().filter(useful).find(|l| l.starts_with("ERROR:")).or_else(|| text.iter().rev().find(useful)).map(String::as_str).unwrap_or("yt-dlp");
    let mut l = l.trim_start_matches("ERROR:").trim();
    for tail in ["; please report this issue", " (caused by", ". Use --cookies", " Use --cookies"] {
        if let Some(i) = l.find(tail) { l = &l[..i]; }
    }
    l.chars().take(300).collect()
}

fn errors(text: &[String]) -> String {
    let marked: Vec<&str> = text.iter().filter(|l| l.starts_with("ERROR:") || l.contains("[PYI-")).map(String::as_str).collect();
    if marked.is_empty() { text.join("\n") } else { marked.join("\n") }.to_lowercase().replace('\u{2019}', "'")
}

fn sort(text: &[String]) -> Bad {
    let e = errors(text);
    let has = |l: &[&str]| l.iter().any(|x| e.contains(x));
    let line = || last_line(text);
    // about the video, though it says "sign in" too
    if has(&["confirm your age", "age-restricted", "age restricted", "inappropriate for some users"]) { return Bad::Gone(line()); }
    if has(&["sign in to confirm", "not a bot", "http error 429", "too many requests", "captcha", "rate-limited", "rate limited", "try again later", "http error 403", "please sign in", "login required"]) { return Bad::Refused; }
    if has(&["unable to connect to proxy", "getaddrinfo", "failed to resolve", "name resolution", "failed to establish a new connection", "network is unreachable", "timed out",
        "connection aborted", "connection reset", "connection refused", "remote end closed", "remotedisconnected", "incompleteread", "ssl: unexpected_eof", "eof occurred",
        "winerror 10051", "winerror 10053", "winerror 10054", "winerror 10060", "winerror 10061", "winerror 10065", "errno 11001"]) { return Bad::Offline; }
    if has(&["unavailable", "not available", "isn't available", "private video", "video is private", "been removed", "been terminated", "members-only", "members only", "join this channel", "premieres in",
        "live event", "copyright", "drm", "in your country", "does not pass filter", "larger than max-filesize"]) { return Bad::Gone(line()); }
    if has(&["[pyi-"]) { return Bad::Tool(line()); }
    Bad::Other(line())
}

/// YouTube changes something every few weeks, and this is how a yt-dlp that doesn't know it yet fails
fn outdated(text: &[String]) -> bool {
    let e = errors(text);
    ["unable to extract", "failed to extract", "extraction failed", "http error 403", "requested format is not available", "only images are available", "no video formats found", "challenge solving failed", "failed to parse json", "no such option", "keyerror", "typeerror"]
        .iter().any(|x| e.contains(x))
}

/// Runs something with yt-dlp, and once more if it failed like an outdated one and there is a newer
fn with_tool<T>(on: &dyn Fn(Step), stop: &AtomicBool, step: Step, work: &dyn Fn(&Tool) -> Result<T, (Bad, bool)>) -> Result<T, Bad> {
    let tool = ready(None, on, stop)?;
    on(step.clone());
    let (bad, old) = match work(&tool) { Ok(v) => return Ok(v), Err(e) => e };
    if !old || bad == Bad::Stopped { return Err(bad); }
    match ready(Some(&tool.version), on, stop) {
        Ok(new) if new.version != tool.version => { on(step); work(&new).map_err(|e| e.0) }
        Err(Bad::Stopped) => Err(Bad::Stopped),
        _ => Err(bad),
    }
}

// ---------- search ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub channel: String,
    /// whole seconds, the search doesn't tell more
    pub secs: f64,
    pub views: u64,
    /// the channel has a check mark
    pub verified: bool,
    /// beginning of the description
    pub about: String,
}

impl Video {
    /// Made by YouTube from what the label sent, for the "<artist> - Topic" channel. The search often shows such a
    /// channel under the artist's own name, but the description always starts the same way.
    pub fn from_label(&self) -> bool {
        self.channel.ends_with(" - Topic") || self.about.starts_with("Provided to YouTube by")
    }
}

/// An id goes into addresses and file names
pub fn good_id(id: &str) -> bool {
    id.len() == 11 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Streams that are on right now and other things without a length are left out
fn parse_search(json: &str) -> Option<Vec<Video>> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let s = |e: &serde_json::Value, k: &str| e[k].as_str().unwrap_or_default().trim().to_string();
    Some(v["entries"].as_array()?.iter().filter_map(|e| {
        let id = s(e, "id");
        let secs = e["duration"].as_f64().filter(|d| *d > 0.0)?;
        let channel = Some(s(e, "channel")).filter(|c| !c.is_empty()).unwrap_or_else(|| s(e, "uploader"));
        good_id(&id).then(|| Video {
            id, title: s(e, "title"), channel, secs, views: e["view_count"].as_f64().unwrap_or(0.0) as u64,
            verified: e["channel_is_verified"].as_bool().unwrap_or(false), about: s(e, "description"),
        })
    }).collect())
}

fn look(query: &str, n: usize, on: &dyn Fn(Step), stop: &AtomicBool) -> Result<Vec<Video>, Bad> {
    let query = query.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if query.is_empty() { return Ok(vec![]); }
    // one argument after "--" and behind the prefix: it can't become an option or an address
    let what = format!("ytsearch{}:{}", n.clamp(1, 20), query.chars().take(200).collect::<String>());
    with_tool(on, stop, Step::Search, &|tool| {
        let tmp = Temp::new().map_err(|e| (e, false))?;
        let mut cmd = command(tool, &tmp);
        cmd.args(["--flat-playlist", "--dump-single-json", "--"]).arg(&what);
        let out = run(&mut cmd, Duration::from_secs(60), &mut |_| {}, stop).map_err(|e| (e, false))?;
        let found = out.text.iter().find(|l| l.starts_with('{')).and_then(|l| parse_search(l));
        match found {
            Some(l) if out.ok || !l.is_empty() => Ok(l),
            _ => Err((sort(&out.text), outdated(&out.text))),
        }
    })
}

pub fn search(query: &str, n: usize, on: &dyn Fn(Step), stop: &AtomicBool) -> Result<Vec<Video>, Fail> {
    Ok(look(query, n, on, stop)?)
}

// ---------- choosing ----------

/// 0 for the length the song usually has, up to 1 for one that hardly anybody has: the catalog also holds leaks,
/// cuts and videos with a long intro under the same name
fn rare(track: &Track, secs: f64) -> f64 {
    let near = |a: f64| track.versions.iter().filter(|v| v.synced && (v.secs - a).abs() <= 2.5).count() as f64;
    let most = track.versions.iter().filter(|v| v.synced).map(|v| near(v.secs)).fold(0.0, f64::max);
    // too few to tell, or the very one that was chosen in the search
    if most < 2.0 || (track.secs - secs).abs() <= 1.5 { return 0.0; }
    1.0 - near(secs) / most
}

/// The author's own video may be longer than the song by a scene in front of it: that is still the song, only the
/// lyrics don't fit it. Taken when nothing of the right length is there.
const SCENE: f64 = 30.0;

/// None when it's another song, another version of it or another length
fn score(v: &Video, track: &Track, any_length: bool) -> Option<f64> {
    let mut s = 0.0;
    if v.secs > MAX_SECS as f64 { return None; }
    if let Some(gap) = length_gap(track, v.secs, true) {
        // half a second is what rounding takes; up to 2 s is an intro or a tail, further away the lyrics are off
        let gap = (gap - 0.5).max(0.0);
        if any_length && gap <= SCENE && (v.from_label() || has_artist(&track.artist, &v.channel)) {
            s -= gap;
        } else {
            if gap > 3.5 { return None; }
            s -= if gap <= 1.5 { gap * 4.0 } else { 6.0 + (gap - 1.5) * 15.0 };
        }
        s -= 14.0 * rare(track, v.secs);
    }
    let mut kinds = kinds_in(&v.title, track);
    // channels that make nothing else
    for k in variant_words(&v.channel) {
        if ["karaoke", "nightcore", "8d", "reaction"].contains(&k) && !kinds.contains(&k) { kinds.push(k); }
    }
    if !kind_fits(track, &kinds) { return None; }
    s -= title_gap(&track.title, &v.title)?;
    let label = v.from_label();
    let own = has_artist(&track.artist, &v.channel);
    // the label's videos are called by the song alone, the artist is in the channel or the description
    if !own && !has_artist(&track.artist, &v.title) && !(label && has_artist(&track.artist, &v.about)) { return None; }
    let extra = extra_words(&v.title, track);
    if extra > 6 { return None; }
    s -= 3.0 * extra as f64;
    let title = v.title.to_lowercase();
    let is = |w: &str| title.contains(w);
    s += if label { 24.0 }
        else if is("audio") && (own || v.verified) { 20.0 }
        else if own && is("lyric") { 14.0 }
        // the picture may start before the music or stop it halfway
        else if is("official") && is("video") { 6.0 }
        else if is("lyric") || is("\u{442}\u{435}\u{43a}\u{441}\u{442}") /* Russian "lyrics" */ { 9.0 }
        else if is("audio") { 8.0 }
        else { 2.0 };
    if own { s += 5.0; }
    if v.verified { s += 2.0; }
    Some(s + (v.views as f64 + 1.0).log10())
}

/// Fitting videos, the best first
fn rank<'a>(list: &'a [Video], track: &Track, any_length: bool) -> Vec<&'a Video> {
    if core_words(&track.title).is_empty() { return vec![]; }
    let mut l: Vec<(f64, &Video)> = list.iter().filter_map(|v| Some((score(v, track, any_length)?, v))).collect();
    l.sort_by(|a, b| b.0.total_cmp(&a.0));
    l.into_iter().map(|x| x.1).collect()
}

pub fn pick<'a>(list: &'a [Video], track: &Track) -> Option<&'a Video> {
    rank(list, track, false).first().copied()
}

// ---------- cache ----------

/// audio/index.json
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
struct Index {
    /// by video id
    videos: BTreeMap<String, Saved>,
    /// which video was chosen for a track
    tracks: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
struct Saved {
    file: String,
    secs: f64,
    name: String,
}

static INDEX: Mutex<()> = Mutex::new(());

fn key(t: &Track) -> String {
    let mut kinds = variant_words(&t.title);
    kinds.sort();
    format!("{}|{}|{}|{:.0}", normalize(&t.artist), normalize(&t.title), kinds.join(","), t.secs)
}

impl Index {
    /// Songs whose file is gone are forgotten
    fn load(dir: &Path) -> Index {
        let path = dir.join("index.json");
        let mut i: Index = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let before = i.videos.len();
        i.videos.retain(|_, s| !s.file.contains(['/', '\\']) && dir.join(&s.file).is_file());
        let Index { videos, tracks } = &mut i;
        tracks.retain(|_, id| videos.contains_key(id));
        if i.videos.len() != before { let _ = save_json(&path, &i); }
        i
    }
    fn audio(&self, dir: &Path, id: &str) -> Option<Audio> {
        let s = self.videos.get(id)?;
        Some(Audio { path: dir.join(&s.file), secs: s.secs, from: From::YouTube, name: s.name.clone() })
    }
}

fn audio_dir() -> PathBuf {
    dir().join("audio")
}

fn cached(d: &Path, track: &Track) -> Option<Audio> {
    let _g = INDEX.lock().unwrap_or_else(|e| e.into_inner());
    let i = Index::load(d);
    let id = track.youtube.as_ref().or_else(|| i.tracks.get(&key(track)))?;
    i.audio(d, id)
}

/// Remembers a song and which track it is for; without `new` only the track is added
fn remember(d: &Path, track: &Track, id: &str, new: Option<Saved>) -> Option<Audio> {
    let _g = INDEX.lock().unwrap_or_else(|e| e.into_inner());
    let mut i = Index::load(d);
    if let Some(s) = new { i.videos.insert(id.into(), s); }
    let a = i.audio(d, id)?;
    if track.youtube.is_none() { i.tracks.insert(key(track), id.into()); }
    let _ = save_json(&d.join("index.json"), &i);
    Some(a)
}

// ---------- download ----------

/// "FL <done> <total> <estimate>" as the template below prints it; a number may be NA
fn parse_progress(line: &str) -> Option<f32> {
    let mut p = line.strip_prefix("FL ")?.split(' ').map(|x| x.parse::<f64>().ok());
    let done = p.next()??;
    let total = p.next().flatten().or(p.next().flatten()).filter(|t| *t > 0.0)?;
    Some((done / total).clamp(0.0, 1.0) as f32)
}

fn load(id: &str, ff: &Path, on: &dyn Fn(Step), stop: &AtomicBool) -> Result<Saved, Bad> {
    if !good_id(id) { return Err(Bad::Gone(format!("youtube: {id}"))); }
    with_tool(on, stop, Step::Audio(0.0), &|tool| {
        let tmp = Temp::new().map_err(|e| (e, false))?;
        let mut cmd = command(tool, &tmp);
        // the sound as it is, ffmpeg reads both; fixing the container would need ffmpeg here
        cmd.args(["--format", "ba[ext=webm]/ba[ext=m4a]/ba", "--fixup", "never", "--output", "%(id)s.%(ext)s"])
            .args(["--max-filesize", &format!("{MAX_MB}M"), "--match-filters", &format!("!is_live & duration <=? {MAX_SECS}")])
            .args(["--print", "before_dl:NAME %(title)s", "--no-simulate", "--no-quiet", "--progress", "--newline"])
            .args(["--progress-template", "download:FL %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s"])
            .arg("--").arg(format!("https://www.youtube.com/watch?v={id}"));
        let mut name = String::new();
        let mut shown = 0.0;
        // YouTube may ask to wait before the first byte, as long as an ad would take; yt-dlp is silent meanwhile
        let out = run(&mut cmd, Duration::from_secs(150), &mut |l| {
            if let Some(p) = parse_progress(l).filter(|p| *p > shown) { shown = p; on(Step::Audio(p)); }
            if let Some(n) = l.strip_prefix("NAME ") { name = n.to_string(); }
        }, stop).map_err(|e| (e, false))?;
        let file = fs::read_dir(&tmp.0).into_iter().flatten().flatten().map(|e| e.path())
            .find(|p| p.is_file() && p.file_stem().is_some_and(|s| s == id) && !p.extension().is_some_and(|x| x == "part" || x == "ytdl"));
        let Some(file) = file.filter(|_| out.ok) else { return Err((sort(&out.text), outdated(&out.text))) };
        let secs = tags(ff, &file).ok_or_else(|| (Bad::Other(t!("ffmpeg not found").into()), false))?.secs;
        if secs <= 0.0 || silent(ff, &file) { return Err((Bad::Gone(t!("the downloaded file has no sound").into()), false)); }
        let disk = |e: std::io::Error| (Bad::Other(format!("{}: {e}", audio_dir().display())), false);
        stopped(stop).map_err(|e| (e, false))?;
        fs::create_dir_all(audio_dir()).map_err(disk)?;
        let kept = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let to = audio_dir().join(&kept);
        // it may be there already and be played right now
        if let Err(e) = fs::rename(&file, &to) && !to.is_file() { return Err(disk(e)); }
        Ok(Saved { file: kept, secs, name })
    })
}

/// Sound of a track: from the cache without any network, or found on YouTube and downloaded
pub fn fetch(track: &Track, ff: &Path, on: &dyn Fn(Step), stop: &AtomicBool) -> Result<Audio, Fail> {
    let d = audio_dir();
    if let Some(a) = cached(&d, track) { return Ok(a); }
    let keep = |id: &str, s: Saved| remember(&d, track, id, Some(s)).ok_or(Fail::Other(d.display().to_string()));
    if let Some(id) = &track.youtube { return keep(id, load(id, ff, on, stop)?); }

    let name = format!("{} {}", track.artist, track.title);
    let mut tried: Vec<String> = Vec::new();
    let mut seen: Vec<Video> = Vec::new();
    for query in [Some(name.clone()), Some(format!("{name} official audio")), None] {
        // the last round goes through everything found, with any length
        let list = match &query {
            Some(q) => look(q, RESULTS, on, stop)?,
            None => std::mem::take(&mut seen),
        };
        for v in rank(&list, track, query.is_none()) {
            if tried.len() >= TRIES { break; }
            if tried.contains(&v.id) { continue; }
            // found for another track already
            if let Some(a) = remember(&d, track, &v.id, None) { return Ok(a); }
            tried.push(v.id.clone());
            match load(&v.id, ff, on, stop) {
                Ok(s) => return keep(&v.id, s),
                Err(Bad::Gone(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if tried.len() >= TRIES { break; }
        seen.extend(list);
    }
    Err(Fail::NotFound)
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

    fn video(id: &str, secs: f64, channel: &str, title: &str, about: &str, verified: bool, views: u64) -> Video {
        Video { id: format!("{id:_<11}"), title: title.into(), channel: channel.into(), secs, views, verified, about: about.into() }
    }

    /// What the search really gave for "The Weeknd Blinding Lights"
    fn weeknd() -> Vec<Video> {
        vec![
            video("video", 263.0, "The Weeknd", "The Weeknd - Blinding Lights (Official Video)", "", true, 1_095_000_000),
            video("lyrics", 201.0, "7clouds", "The Weeknd - Blinding Lights (Lyrics)", "", true, 90_000_000),
            video("audio", 204.0, "The Weeknd", "The Weeknd - Blinding Lights (Official Audio)", "", true, 888_000_000),
            video("vma", 199.0, "The Weeknd", "The Weeknd - Blinding Lights (Live On The 2020 MTV VMAs)", "", true, 50_000_000),
            video("orch", 205.0, "ButenkoDV", "Blinding Lights by The Weeknd | The Dmitry Butenko Orchestra", "", false, 1000),
            video("loop", 1170.0, "IDMaxDi", "The Weeknd - Blinding Lights (Extended 20 Minute Loop)", "", false, 1000),
            video("dance", 221.0, "yazou2011", "The-weeknd-blinding-lights-vintage-dance-choreography", "", false, 1000),
            video("livetopic", 254.0, "The Weeknd", "Blinding Lights (Live)", "Provided to YouTube by Universal Music Group", true, 1000),
            video("slowed", 236.0, "slow", "The Weeknd - Blinding Lights (slowed + reverb)", "", false, 30_000_000),
            video("night", 170.0, "Nightcore Reality", "Blinding Lights - The Weeknd", "", false, 1_000_000),
            video("karaoke", 201.0, "Sing King", "The Weeknd - Blinding Lights (Karaoke Version)", "", true, 9_000_000),
            video("cover", 200.0, "Somebody", "The Weeknd - Blinding Lights (cover)", "", false, 9_000_000),
        ]
    }

    fn picked(list: &[Video], t: &Track) -> Option<String> {
        pick(list, t).map(|v| v.id.trim_end_matches('_').to_string())
    }

    #[test]
    fn longer_video_of_the_author() {
        let l = [
            video("own", 173.0, "Some Band", "Some Band ft. Guest - Song Name (Official Video, 2018)", "", true, 20_000_000),
            video("other", 173.0, "Somebody", "Some Band - Song Name", "", false, 6_000),
            // "Somebody watches ... reaction"
            video("react", 166.0, "Streams", "\u{421}\u{41c}\u{41e}\u{422}\u{420}\u{418}\u{422} Some Band - Song Name \u{420}\u{415}\u{410}\u{41a}\u{426}\u{418}\u{42f}", "", false, 56_000),
        ];
        let t = track("Some Band", "Song Name", &[167.0]);
        assert_eq!(picked(&l, &t), None);
        assert_eq!(rank(&l, &t, true).iter().map(|v| v.secs).collect::<Vec<_>>(), [173.0]);
        assert_eq!(rank(&l[..1], &track("Some Band", "Song Name", &[120.0]), true).len(), 0);
    }

    #[test]
    fn either_alphabet() {
        // "Kino - Gruppa krovi": the group's own video is called in Russian
        let l = [
            video("cut", 205.0, "Punisher2d", "Gruppa Kino Gruppa krovi", "", false, 1_211_633),
            video("own", 285.0, "\u{413}\u{440}\u{443}\u{43f}\u{43f}\u{430} \u{41a}\u{418}\u{41d}\u{41e}", "\u{413}\u{440}\u{443}\u{43f}\u{43f}\u{430} \u{43a}\u{440}\u{43e}\u{432}\u{438}", "", true, 73_368_355),
        ];
        assert_eq!(picked(&l, &track("Kino", "Gruppa krovi", &[286.0, 285.0, 282.0, 205.0])).as_deref(), Some("own"));
    }

    #[test]
    fn picks_by_length_and_kind() {
        let mut l = weeknd();
        assert_eq!(picked(&l, &track("The Weeknd", "Blinding Lights", &[200.0])).as_deref(), Some("lyrics"), "the audio is 4 s longer");
        assert_eq!(picked(&l, &track("The Weeknd", "Blinding Lights", &[200.0, 203.0])).as_deref(), Some("audio"));
        assert_eq!(picked(&l, &track("The Weeknd", "Blinding Lights", &[262.5])).as_deref(), Some("video"));
        assert_eq!(picked(&l, &track("The Weeknd", "Blinding Lights (Slowed + Reverb)", &[236.0])).as_deref(), Some("slowed"));
        assert_eq!(picked(&l, &track("The Weeknd", "Blinding Lights (Live)", &[254.0])).as_deref(), Some("livetopic"));
        assert_eq!(picked(&l, &track("The Weeknd", "Blinding Lights", &[230.0])), None);
        assert_eq!(picked(&l, &track("The Weeknd", "Blinding Lights", &[170.0])), None, "nightcore by its channel");
        assert_eq!(picked(&l, &track("The Weeknd", "Blinding Lights", &[])).as_deref(), Some("audio"), "no known length");
        assert_eq!(picked(&l, &track("Muse", "Blinding Lights", &[200.0])), None);
        assert_eq!(picked(&l, &track("The Weeknd", "Starboy", &[200.0])), None);
        l.push(video("topic", 200.0, "The Weeknd - Topic", "Blinding Lights", "", false, 100_000));
        assert_eq!(picked(&l, &track("The Weeknd", "Blinding Lights", &[200.0])).as_deref(), Some("topic"));
        // only lengths with synced lyrics count when there are any
        let mut t = track("The Weeknd", "Blinding Lights", &[263.0, 200.0]);
        t.versions[0].synced = false;
        assert_eq!(picked(&weeknd(), &t).as_deref(), Some("lyrics"));
    }

    #[test]
    fn prefers_the_usual_length() {
        let l = [
            video("leak", 227.0, "Fan", "Somebody - Song (Official Video leak)", "", false, 9_000_000),
            video("lyrics", 178.0, "Fan", "Somebody - Song", "", false, 1000),
        ];
        assert_eq!(picked(&l, &track("Somebody", "Song", &[177.0, 178.0, 178.4, 227.0])).as_deref(), Some("lyrics"));
        assert_eq!(picked(&l, &track("Somebody", "Song", &[227.0, 177.0, 178.0, 178.4])).as_deref(), Some("leak"), "chosen by the user");
    }

    #[test]
    fn picks_russian() {
        // Kino - Blood Type, as the search gives it
        let (kino, song) = ("\u{41a}\u{418}\u{41d}\u{41e}", "\u{413}\u{440}\u{443}\u{43f}\u{43f}\u{430} \u{43a}\u{440}\u{43e}\u{432}\u{438}");
        let group = format!("\u{413}\u{440}\u{443}\u{43f}\u{43f}\u{430} {kino}");
        let l = [
            video("topic", 285.0, &group, song, "Provided to YouTube by somebody", true, 10_000_000),
            video("short", 236.0, &group, song, "Provided to YouTube by somebody", true, 10_000_000),
            video("arena", 291.0, "oleg", &format!("{kino} - {song}. (15.05.2021)"), "", false, 1000),
            video("album", 2832.0, "x", &format!("{kino} - {song}"), "", false, 1000),
            // a cover
            video("cover", 285.0, "x", &format!("{kino} - {song} (\u{43a}\u{430}\u{432}\u{435}\u{440})"), "", false, 1000),
        ];
        assert_eq!(picked(&l, &track("\u{41a}\u{438}\u{43d}\u{43e}", song, &[285.4])).as_deref(), Some("topic"));
        assert_eq!(picked(&l, &track("\u{41a}\u{438}\u{43d}\u{43e}", song, &[236.0])).as_deref(), Some("short"));
    }

    #[test]
    fn reads_the_search() {
        let l = parse_search(r#"{"_type":"playlist","entries":[
            {"id":"4NRXx6U8ABQ","title":"The Weeknd - Blinding Lights (Official Video)","description":"Official","duration":263,"channel":"The Weeknd","view_count":1095719046,"channel_is_verified":true},
            {"id":"live0000000","title":"radio","duration":null,"channel":"x"}, null,
            {"id":"../../../etc","title":"bad id","duration":10},
            {"id":"RcQuuvMHbOM","title":"\u0426\u043e\u0439","duration":233.0,"channel":null,"uploader":"S","view_count":null,"channel_is_verified":null,"description":null}]}"#).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].id.as_str(), l[0].secs, l[0].views, l[0].verified), ("4NRXx6U8ABQ", 263.0, 1095719046, true));
        assert_eq!((l[1].title.as_str(), l[1].channel.as_str()), ("\u{426}\u{43e}\u{439}", "S"));
        assert_eq!(parse_search(r#"{"entries":[null]}"#), Some(vec![]));
        assert_eq!(parse_search("not json"), None);
    }

    #[test]
    fn reads_progress() {
        assert_eq!(parse_progress("FL 1024 4096 NA"), Some(0.25));
        assert_eq!(parse_progress("FL 2048 NA 4096.0"), Some(0.5));
        assert_eq!(parse_progress("FL 5000 4096 NA"), Some(1.0));
        assert_eq!(parse_progress("FL 1024 NA NA"), None);
        assert_eq!(parse_progress("FL NA NA NA"), None);
        assert_eq!(parse_progress("[download] Destination: x"), None);
    }

    #[test]
    fn sorts_errors() {
        let s = |l: &str| { let v = [l.to_string()]; (sort(&v), outdated(&v)) };
        assert_eq!(s("ERROR: [youtube] x: Sign in to confirm you\u{2019}re not a bot. Use --cookies-from-browser").0, Bad::Refused);
        assert_eq!(s("ERROR: unable to download video data: HTTP Error 403: Forbidden"), (Bad::Refused, true));
        assert_eq!(s("ERROR: [youtube] x: Unable to download webpage: HTTP Error 429: Too Many Requests").0, Bad::Refused);
        assert_eq!(s("ERROR: [youtube] x: Video unavailable. This content isn't available, try again later.").0, Bad::Refused);
        assert_eq!(s("ERROR: [youtube] x: Sign in to confirm your age. This video may be inappropriate for some users. Use --cookies"),
            (Bad::Gone("[youtube] x: Sign in to confirm your age. This video may be inappropriate for some users".into()), false));
        for l in ["ERROR: [youtube] x: This video is unavailable", "ERROR: [youtube] x: Private video. Sign in if you've been granted access",
            "ERROR: [youtube] x: The uploader has not made this video available in your country", "[download] File is larger than max-filesize (1 bytes > 2 bytes). Aborting.",
            "[download] x does not pass filter (!is_live), skipping .."] {
            assert!(matches!(s(l).0, Bad::Gone(_)), "{l}");
        }
        assert_eq!(s("ERROR: query \"abc\" page 1: Unable to download API page: ('Unable to connect to proxy', NewConnectionError(\"[WinError 10061]\")) (caused by x); please report this issue on"), (Bad::Offline, false));
        assert_eq!(s("ERROR: [youtube] x: Unable to download webpage: Failed to resolve 'www.youtube.com' ([Errno 11001] getaddrinfo failed)").0, Bad::Offline);
        assert_eq!(s("ERROR: [youtube] x: Unable to extract yt initial data; please report this issue on  https://github.com"), (Bad::Other("[youtube] x: Unable to extract yt initial data".into()), true));
        assert!(s("ERROR: [youtube] x: Requested format is not available. Use --list-formats").1);
        assert!(s("yt-dlp_2025.06.09.exe: error: no such option: --js-runtimes").1);
        // a warning before the error decides nothing
        let v: Vec<String> = ["WARNING: read timed out. Retrying (1/2)...", "ERROR: [youtube] x: Private video", ""].map(String::from).into();
        assert_eq!(sort(&v), Bad::Gone("[youtube] x: Private video".into()));
    }

    #[test]
    fn reads_hashes() {
        let h = "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6";
        let sums = format!("{}  yt-dlp\n{}  yt-dlp.exe\r\n{}  yt-dlp_x86.exe\n", "a".repeat(64), h.to_uppercase(), "b".repeat(64));
        assert_eq!(hash_of(&sums, PROGRAM).as_deref(), Some(h));
        assert_eq!(hash_of(&sums, "yt-dlp.tar.gz"), None);
        assert_eq!(hash_of("short  yt-dlp.exe", PROGRAM), None);
        assert!(good_tag("2026.12.12") && good_tag("2026.12.12.232959"));
        assert!(!good_tag("latest") && !good_tag("../1") && !good_tag("1/2") && !good_tag("") && !good_tag("1..2"));
    }

    #[test]
    fn remembers_songs() {
        let d = std::env::temp_dir().join(format!("fl_youtube_index_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let t = track("The Weeknd", "Blinding Lights", &[200.0]);
        assert_eq!(cached(&d, &t), None);
        fs::write(d.join("fHI8X4OXluQ.webm"), b"x").unwrap();
        let s = Saved { file: "fHI8X4OXluQ.webm".into(), secs: 203.6, name: "n".into() };
        assert!(remember(&d, &t, "fHI8X4OXluQ", Some(s)).is_some());
        assert_eq!(cached(&d, &track("the weeknd", "Blinding Lights (Official Video)", &[200.2])).unwrap().secs, 203.6);
        assert_eq!(cached(&d, &track("The Weeknd", "Blinding Lights (Slowed)", &[200.0])), None);
        // the same video for another track, and by its id
        assert_eq!(remember(&d, &track("The Weeknd", "BL", &[1.0]), "4NRXx6U8ABQ", None), None);
        assert!(remember(&d, &track("The Weeknd", "BL", &[1.0]), "fHI8X4OXluQ", None).is_some());
        assert!(cached(&d, &Track { youtube: Some("fHI8X4OXluQ".into()), ..Default::default() }).is_some());
        // the file is deleted: forgotten
        fs::remove_file(d.join("fHI8X4OXluQ.webm")).unwrap();
        assert_eq!(cached(&d, &t), None);
        assert_eq!(serde_json::from_slice::<Index>(&fs::read(d.join("index.json")).unwrap()).unwrap(), Index::default());
        let _ = fs::remove_dir_all(&d);
    }

    /// CLIPFORGE_DATA has to point to a scratch folder, FL_FFMPEG to ffmpeg.exe
    #[test]
    #[ignore]
    fn real_download() {
        assert!(std::env::var_os("CLIPFORGE_DATA").is_some(), "set CLIPFORGE_DATA");
        let ff = PathBuf::from(std::env::var_os("FL_FFMPEG").expect("FL_FFMPEG"));
        let go = AtomicBool::new(false);
        let t = track("The Weeknd", "Blinding Lights", &[200.0]);
        let a = fetch(&t, &ff, &|s| println!("{s:?}"), &go).unwrap();
        assert!((a.secs - 200.0).abs() < 5.0 && a.path.is_file());
        let at = Instant::now();
        assert_eq!(fetch(&t, &ff, &|s| panic!("{s:?}"), &go).unwrap(), a);
        assert!(at.elapsed() < Duration::from_millis(200));
    }
}
