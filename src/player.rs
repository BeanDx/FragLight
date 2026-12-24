// Video player of the Highlights viewer. ffmpeg (the one that makes the clips) decodes the picture in its own
// process and sends raw NV12 frames, a thread keeps a short queue of them, and the shader widget puts the one
// that is due straight into a texture. The sound is decoded once as a whole and follows the same clock.
// While a clip plays the window is only redrawn: the interface isn't rebuilt for every frame.
use crate::{ACC, MONO_B, Msg, ca, fade};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::widget::shader::{self, Viewport};
use iced::{Color, Element, Length, Point, Rectangle, Renderer, Size, Theme, mouse, wgpu, window};
use std::collections::VecDeque;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Volume 0..1 (f32 bits) and mute, the same for every clip until the app is closed
static VOLUME: AtomicU32 = AtomicU32::new(0.8f32.to_bits());
static MUTED: AtomicBool = AtomicBool::new(false);

/// CLIPFORGE_PLAYER_LOG=1 prints how smooth it was when a clip is closed (for testing)
fn stats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("CLIPFORGE_PLAYER_LOG").is_some())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- what's in the file ----

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Info {
    pub w: u32,
    pub h: u32,
    pub fps: f64,
    pub secs: f64,
    bt709: bool,
    sound: bool,
}

/// Takes about 0.1 s, call it in the background
pub fn probe(ff: &std::path::Path, path: &str) -> Option<Info> {
    let mut cmd = Command::new(ff);
    cmd.args(["-hide_banner", "-nostdin", "-i", path]);
    clipforge_core::util::no_window(&mut cmd);
    parse_info(&String::from_utf8_lossy(&cmd.output().ok()?.stderr))
}

fn parse_info(log: &str) -> Option<Info> {
    let secs = log.split("Duration: ").nth(1)?.split(',').next()?.trim().split(':').map(|x| x.parse::<f64>().ok()).try_fold(0.0, |a, x| Some(a * 60.0 + x?))?;
    let video = log.lines().find(|l| l.contains("Stream #") && l.contains(" Video: ") && !l.contains("attached pic"))?;
    let size = |s: &str| -> Option<(u32, u32)> {
        let (w, h) = s.split(' ').next()?.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?)).filter(|&(w, h)| w >= 16 && h >= 16)
    };
    let (w, h) = video.split(", ").find_map(size)?;
    let rate = |unit: &str| video.split(", ").find_map(|s| s.strip_suffix(unit)?.trim().parse::<f64>().ok()).filter(|f| *f >= 1.0);
    Some(Info {
        w,
        h,
        fps: rate(" fps").or_else(|| rate(" tbr")).unwrap_or(60.0),
        secs,
        bt709: video.contains("bt709"),
        sound: log.lines().any(|l| l.contains("Stream #") && l.contains(" Audio: ")),
    })
}

/// Size and frame rate to decode to. level goes up when the PC can't keep up
fn output(i: &Info, level: usize) -> (u32, u32, f64) {
    let (side, cap) = [(1920.0, 121.0), (1920.0, 61.0), (1280.0, 61.0)][level.min(2)];
    let k = (side / i.w.max(i.h) as f64).min(1.0);
    let even = |v: u32| ((v as f64 * k).round() as u32).max(2) & !1;
    let mut fps = i.fps;
    while fps > cap {
        fps /= 2.0;
    }
    (even(i.w), even(i.h), fps)
}

// ---- playing ----

/// Position in the clip: runs on from pos since the given moment, None is a pause
struct Clock {
    pos: f64,
    since: Option<Instant>,
}

impl Clock {
    fn at(&self, now: Instant) -> f64 {
        self.pos + self.since.map_or(0.0, |s| now.saturating_duration_since(s).as_secs_f64())
    }
}

struct Pic {
    at: f64,
    data: Vec<u8>,
}

struct State {
    /// number of the running decoder: an older one sees that it's not needed any more
    run: u64,
    queue: VecDeque<Pic>,
    /// used buffers, so that megabytes aren't allocated for every frame
    pool: Vec<Vec<u8>>,
    /// the decoder has reached the end
    eof: bool,
    cur: Option<Pic>,
    cur_id: u64,
    size: (u32, u32),
    fps: f64,
    /// what the player asked for; the clock may still wait for a frame
    play: bool,
    /// the first frame after a start or a seek isn't here yet
    waiting: Option<Instant>,
    /// where to go once it is
    next: Option<f64>,
    /// the position is being dragged
    held: bool,
    ended: bool,
    level: usize,
    stalls: u32,
    behind: Option<Instant>,
    shown: u32,
    skipped: u32,
    /// redraws while playing, and milliseconds between them for CLIPFORGE_PLAYER_LOG
    redraws: Vec<f32>,
    redrawn: Option<Instant>,
}

pub struct Shared {
    ff: PathBuf,
    path: String,
    pub info: Info,
    st: Mutex<State>,
    /// room in the queue, or the decoder isn't needed any more
    room: Condvar,
    clock: Mutex<Clock>,
    proc: Mutex<Option<Child>>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Player({})", self.path)
    }
}

/// How the clip goes on after a tick
#[derive(Debug, PartialEq, Clone, Copy)]
enum Tick {
    Still,
    Runs,
    Ended,
    /// not a single frame could be decoded
    Broken,
}

impl State {
    fn show(&mut self, p: Pic) {
        if let Some(old) = self.cur.replace(p) {
            self.pool.push(old.data);
        }
        self.cur_id += 1;
        self.shown += 1;
    }

    /// Frames to keep ready: 50 MB, but at least 8
    fn room(&self) -> usize {
        (50_000_000 / (self.size.0 * self.size.1 * 3 / 2).max(1) as usize).clamp(8, 24)
    }
}

impl Shared {
    /// Decodes from this second on
    fn start(self: &Arc<Self>, st: &mut State, at: f64) {
        let at = at.clamp(0.0, (self.info.secs - 2.0 / st.fps).max(0.0));
        st.run += 1;
        while let Some(p) = st.queue.pop_front() {
            st.pool.push(p.data);
        }
        let (w, h, fps) = output(&self.info, st.level);
        if (w, h) != st.size {
            st.pool.clear();
        }
        (st.size, st.fps) = ((w, h), fps);
        (st.eof, st.ended, st.behind, st.waiting) = (false, false, None, Some(Instant::now()));
        *lock(&self.clock) = Clock { pos: at, since: None };
        self.room.notify_all();
        let (me, run) = (self.clone(), st.run);
        std::thread::spawn(move || me.decode(run, at, w, h, fps));
    }

    fn decode(&self, run: u64, from: f64, w: u32, h: u32, fps: f64) {
        let out = {
            let mut proc = lock(&self.proc);
            stop(&mut proc);
            // several seeks in a row: only the last one gets a process
            if lock(&self.st).run != run {
                return;
            }
            let mut cmd = Command::new(&self.ff);
            cmd.args(["-v", "error", "-nostdin"]);
            // up to Full HD the processor is quicker than getting frames back from the video card
            if self.info.w.max(self.info.h) > 1920 {
                cmd.args(["-hwaccel", "auto"]);
            }
            cmd.args(["-ss", &format!("{from:.4}"), "-i", &self.path, "-map", "0:v:0", "-vf", &format!("fps={fps},scale={w}:{h}:flags=fast_bilinear")]);
            cmd.args(["-pix_fmt", "nv12", "-f", "rawvideo", "-"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
            clipforge_core::util::no_window(&mut cmd);
            let mut child = cmd.spawn().ok();
            let out = child.as_mut().and_then(|c| c.stdout.take());
            *proc = child;
            out
        };
        let size = (w * h * 3 / 2) as usize;
        if let Some(mut out) = out {
            for k in 0u32.. {
                let mut data = lock(&self.st).pool.pop().unwrap_or_default();
                data.resize(size, 0);
                if out.read_exact(&mut data).is_err() {
                    break;
                }
                let mut st = lock(&self.st);
                while st.run == run && st.queue.len() >= st.room() {
                    st = self.room.wait(st).unwrap_or_else(|e| e.into_inner());
                }
                if st.run != run {
                    return;
                }
                st.queue.push_back(Pic { at: from + k as f64 / fps, data });
            }
        }
        let mut st = lock(&self.st);
        if st.run == run {
            st.eof = true;
        }
    }

    /// Called on every redraw: picks the frame that is due
    fn tick(self: &Arc<Self>, now: Instant) -> Tick {
        let mut guard = lock(&self.st);
        let st = &mut *guard;
        if st.waiting.is_some() {
            if let Some(p) = st.queue.pop_front() {
                lock(&self.clock).pos = p.at;
                st.show(p);
            } else if !st.eof {
                return Tick::Runs;
            } else if st.cur.is_none() {
                return Tick::Broken;
            }
            st.waiting = None;
            self.room.notify_all();
            if let Some(at) = st.next.take() {
                self.start(st, at);
                return Tick::Runs;
            }
            if st.play && !st.held {
                lock(&self.clock).since = Some(now);
            }
        }
        let t = {
            let c = lock(&self.clock);
            if c.since.is_none() {
                return Tick::Still;
            }
            c.at(now)
        };
        if let Some(t) = st.redrawn.replace(now).filter(|_| stats()) {
            st.redraws.push(now.saturating_duration_since(t).as_secs_f32() * 1000.0);
        }
        let mut got = 0;
        while st.queue.front().is_some_and(|p| p.at <= t + 0.002) {
            let p = st.queue.pop_front().unwrap();
            st.show(p);
            got += 1;
        }
        if got > 0 {
            st.skipped += got - 1;
            self.room.notify_all();
        }
        let at = st.cur.as_ref().map_or(0.0, |p| p.at);
        let late = t - at;
        if !st.queue.is_empty() {
            st.behind = None;
        } else if st.eof {
            if late >= 1.0 / st.fps {
                st.play = false;
                st.ended = true;
                *lock(&self.clock) = Clock { pos: self.info.secs, since: None };
                return Tick::Ended;
            }
        } else if late > 3.0 {
            // the window was hidden: straight to where the sound is
            self.start(st, t);
        } else if late > 0.1 {
            // decoding is usually many times faster than playing, so it catches up by itself
            if now.saturating_duration_since(*st.behind.get_or_insert(now)) > Duration::from_millis(350) {
                st.behind = None;
                st.stalls += 1;
                *lock(&self.clock) = Clock { pos: at, since: Some(now) };
                if st.stalls >= 3 && st.level < 2 {
                    st.level += 1;
                    st.stalls = 0;
                    self.start(st, at);
                }
            }
        }
        Tick::Runs
    }

    pub fn seek(self: &Arc<Self>, at: f64) {
        let mut guard = lock(&self.st);
        let st = &mut *guard;
        st.ended = false;
        // a decoder is still starting: go there right after its first frame
        if st.waiting.is_some() {
            st.next = Some(at);
            lock(&self.clock).pos = at.clamp(0.0, self.info.secs);
        } else {
            self.start(st, at);
        }
    }

    /// The position is taken with the mouse or let go
    fn hold(&self, on: bool) {
        let mut st = lock(&self.st);
        st.held = on;
        let mut c = lock(&self.clock);
        let now = Instant::now();
        if on {
            *c = Clock { pos: c.at(now), since: None };
        } else if st.play && st.waiting.is_none() {
            c.since = Some(now);
        }
    }

    fn set_play(self: &Arc<Self>, on: bool) {
        let mut guard = lock(&self.st);
        let st = &mut *guard;
        st.play = on;
        if on && st.ended {
            self.start(st, 0.0);
            return;
        }
        let mut c = lock(&self.clock);
        let now = Instant::now();
        let pos = c.at(now);
        *c = Clock { pos, since: (on && !st.held && st.waiting.is_none()).then_some(now) };
    }

    /// Position in seconds, never past the end
    fn pos(&self) -> f64 {
        lock(&self.clock).at(Instant::now()).min(self.info.secs)
    }
}

fn stop(proc: &mut Option<Child>) {
    if let Some(mut c) = proc.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

pub struct Player {
    pub sh: Arc<Shared>,
    _audio: Option<cpal::Stream>,
}

impl Player {
    /// Opens the clip and starts playing
    pub fn new(ff: PathBuf, path: String, info: Info) -> Player {
        let (w, h, fps) = output(&info, 0);
        let st = State {
            run: 0,
            queue: VecDeque::new(),
            pool: Vec::new(),
            eof: false,
            cur: None,
            cur_id: 0,
            size: (w, h),
            fps,
            play: true,
            waiting: None,
            next: None,
            held: false,
            ended: false,
            level: 0,
            stalls: 0,
            behind: None,
            shown: 0,
            skipped: 0,
            redraws: Vec::new(),
            redrawn: None,
        };
        let sh = Arc::new(Shared {
            ff,
            path,
            info,
            st: Mutex::new(st),
            room: Condvar::new(),
            clock: Mutex::new(Clock { pos: 0.0, since: None }),
            proc: Mutex::new(None),
        });
        sh.start(&mut lock(&sh.st), 0.0);
        let audio = if info.sound { sound(&sh) } else { None };
        Player { sh, _audio: audio }
    }

    pub fn playing(&self) -> bool {
        lock(&self.sh.st).play
    }

    pub fn toggle(&self) {
        self.sh.set_play(!self.playing());
    }

    /// Seconds forward or back
    pub fn skip(&self, secs: f64) {
        let from = lock(&self.sh.st).next.unwrap_or_else(|| self.sh.pos());
        self.sh.seek((from + secs).clamp(0.0, self.sh.info.secs));
    }
}

impl Drop for Player {
    /// The file is free after this: it can be moved to the Recycle Bin
    fn drop(&mut self) {
        {
            let mut st = lock(&self.sh.st);
            st.run += 1;
            if stats() {
                let mut ms = std::mem::take(&mut st.redraws);
                ms.sort_by(f32::total_cmp);
                let at = |q: f32| ms.get((ms.len() as f32 * q) as usize).copied().unwrap_or(0.0);
                eprintln!(
                    "player: {} frames taken, {} of them skipped, {} stalls, level {}; {} redraws, ms between them: half {:.1}, 99% {:.1}, 99.9% {:.1}",
                    st.shown, st.skipped, st.stalls, st.level, ms.len(), at(0.5), at(0.99), at(0.999)
                );
            }
        }
        self.sh.room.notify_all();
        stop(&mut lock(&self.sh.proc));
    }
}

// ---- sound ----

/// The whole track in memory, 16-bit stereo at the rate of the sound card
fn decode_sound(ff: &std::path::Path, path: &str, rate: u32) -> Vec<i16> {
    let mut cmd = Command::new(ff);
    cmd.args(["-v", "error", "-nostdin", "-i", path, "-map", "0:a:0", "-ac", "2", "-ar", &rate.to_string(), "-f", "s16le", "-"]);
    clipforge_core::util::no_window(&mut cmd);
    cmd.output().map(|o| o.stdout.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()).unwrap_or_default()
}

/// Follows the clock. Starts and stops are faded over a few milliseconds, otherwise they click
struct Follow {
    /// next sample to play
    at: i64,
    gain: f32,
}

impl Follow {
    /// target: sample that should be heard now, None on pause
    fn fill(&mut self, pcm: &[i16], rate: f64, target: Option<i64>, volume: f32, frames: usize, mut out: impl FnMut(usize, f32, f32)) {
        if let Some(t) = target {
            // a seek, or the clock was held for a late frame
            if (self.at - t).abs() as f64 > rate * 0.05 {
                self.at = t;
            }
        }
        let want = if target.is_some() { volume } else { 0.0 };
        let step = (1.0 / (rate * 0.008)) as f32;
        for i in 0..frames {
            self.gain += (want - self.gain).clamp(-step, step);
            let k = self.at * 2;
            let s = |c: i64| usize::try_from(k + c).ok().and_then(|k| pcm.get(k)).map_or(0.0, |v| *v as f32 / 32768.0 * self.gain);
            out(i, s(0), s(1));
            if target.is_some() || self.gain > 0.0 {
                self.at += 1;
            }
        }
    }
}

fn sound(sh: &Arc<Shared>) -> Option<cpal::Stream> {
    let pcm: Arc<OnceLock<Vec<i16>>> = Arc::default();
    let sh = sh.clone();
    open(move |rate| {
        let (load, ff, path) = (pcm.clone(), sh.ff.clone(), sh.path.clone());
        std::thread::spawn(move || load.set(decode_sound(&ff, &path, rate)));
        let mut follow = Follow { at: 0, gain: 0.0 };
        move |delay: Duration, frames: usize, out: &mut dyn FnMut(usize, f32, f32)| {
            let target = {
                let c = lock(&sh.clock);
                c.since.map(|_| (c.at(Instant::now() + delay) * rate as f64) as i64)
            };
            let v = if MUTED.load(Ordering::Relaxed) { 0.0 } else { f32::from_bits(VOLUME.load(Ordering::Relaxed)) };
            // squared: closer to how loudness is heard
            follow.fill(pcm.get().map_or(&[], |p| p), rate as f64, target, v * v, frames, out);
        }
    })
}

/// Stream of the default sound card. make gets its rate and gives the source: it is called with the time until
/// the first sample is heard, the number of frames and where to put them (frame, left, right)
fn open<F>(make: impl FnOnce(u32) -> F) -> Option<cpal::Stream>
where
    F: FnMut(Duration, usize, &mut dyn FnMut(usize, f32, f32)) + Send + 'static,
{
    let dev = cpal::default_host().default_output_device()?;
    let sup = dev.default_output_config().ok()?;
    let fmt = sup.sample_format();
    let cfg: cpal::StreamConfig = sup.into();
    let (ch, rate) = (cfg.channels as usize, cfg.sample_rate.0);
    let mut source = make(rate);
    let mut fill = move |info: &cpal::OutputCallbackInfo, frames: usize, out: &mut dyn FnMut(usize, f32, f32)| {
        let ts = info.timestamp();
        // what's written now is heard a little later
        source(ts.playback.duration_since(&ts.callback).unwrap_or_default(), frames, out);
    };
    let put = move |f: &mut [f32], l: f32, r: f32| {
        f.fill(0.0);
        if let [a, b, ..] = f {
            (*a, *b) = (l, r);
        } else if let [a] = f {
            *a = (l + r) * 0.5;
        }
    };
    let err = |e| log::warn!("player: sound: {e}");
    let stream = match fmt {
        cpal::SampleFormat::F32 => dev.build_output_stream(
            &cfg,
            move |data: &mut [f32], i: &_| fill(i, data.len() / ch, &mut |k, l, r| put(&mut data[k * ch..(k + 1) * ch], l, r)),
            err,
            None,
        ),
        cpal::SampleFormat::I16 => {
            let mut tmp = vec![0.0f32; ch];
            dev.build_output_stream(
                &cfg,
                move |data: &mut [i16], i: &_| {
                    fill(i, data.len() / ch, &mut |k, l, r| {
                        put(&mut tmp, l, r);
                        data[k * ch..(k + 1) * ch].iter_mut().zip(&tmp).for_each(|(d, v)| *d = (v * 32767.0) as i16);
                    })
                },
                err,
                None,
            )
        }
        _ => return None,
    }
    .ok()?;
    stream.play().ok()?;
    Some(stream)
}

/// Plays samples from memory (48 kHz stereo): a track on the Sound step or the listening preview
pub struct Sound {
    clock: Arc<Mutex<Clock>>,
    secs: f64,
    _stream: cpal::Stream,
}

impl Sound {
    /// Starts at this second; None without a sound card
    pub fn new(pcm: Arc<Vec<i16>>, from: f64) -> Option<Sound> {
        const RATE: u32 = clipforge_core::music::RATE;
        let secs = pcm.len() as f64 / (RATE * 2) as f64;
        let clock = Arc::new(Mutex::new(Clock { pos: from.clamp(0.0, secs), since: Some(Instant::now()) }));
        let c = clock.clone();
        let stream = open(move |rate| {
            let ready: Arc<OnceLock<Arc<Vec<i16>>>> = Arc::default();
            if rate == RATE {
                let _ = ready.set(pcm);
            } else {
                let ready = ready.clone();
                std::thread::spawn(move || ready.set(Arc::new(resample(&pcm, RATE, rate))));
            }
            // CLIPFORGE_MUTE keeps tests quiet
            let mute = std::env::var("CLIPFORGE_MUTE").is_ok();
            let mut follow = Follow { at: (from * rate as f64) as i64, gain: 0.0 };
            move |delay: Duration, frames: usize, out: &mut dyn FnMut(usize, f32, f32)| {
                let target = {
                    let c = lock(&c);
                    c.since.map(|_| (c.at(Instant::now() + delay) * rate as f64) as i64)
                };
                let v = if mute { 0.0 } else { f32::from_bits(VOLUME.load(Ordering::Relaxed)) };
                follow.fill(ready.get().map_or(&[], |p| p), rate as f64, target, v * v, frames, out);
            }
        })?;
        Some(Sound { clock, secs, _stream: stream })
    }

    pub fn pos(&self) -> f64 {
        lock(&self.clock).at(Instant::now()).min(self.secs)
    }

    pub fn secs(&self) -> f64 {
        self.secs
    }

    pub fn playing(&self) -> bool {
        let c = lock(&self.clock);
        c.since.is_some() && c.at(Instant::now()) < self.secs
    }

    pub fn play(&self, on: bool) {
        let mut c = lock(&self.clock);
        let now = Instant::now();
        let pos = c.at(now);
        // at the end play starts over
        *c = Clock { pos: if on && pos >= self.secs - 0.05 { 0.0 } else { pos.min(self.secs) }, since: on.then_some(now) };
    }

    pub fn seek(&self, at: f64) {
        let mut c = lock(&self.clock);
        c.pos = at.clamp(0.0, self.secs);
        c.since = c.since.map(|_| Instant::now());
    }
}

/// Stereo samples at another rate (cubic)
fn resample(x: &[i16], from: u32, to: u32) -> Vec<i16> {
    let n = x.len() / 2;
    if n == 0 {
        return Vec::new();
    }
    let step = from as f64 / to as f64;
    let len = (n as f64 / step) as usize;
    let mut out = Vec::with_capacity(len * 2);
    for i in 0..len {
        let p = i as f64 * step;
        let (k, t) = (p as isize, p.fract() as f32);
        for c in 0..2 {
            let s = |d: isize| x[(k + d).clamp(0, n as isize - 1) as usize * 2 + c] as f32;
            let (a, b, d, e) = (s(-1), s(0), s(1), s(2));
            let v = b + 0.5 * t * (d - a + t * (2.0 * a - 5.0 * b + 4.0 * d - e + t * (3.0 * (b - d) + e - a)));
            out.push(v.clamp(-32768.0, 32767.0) as i16);
        }
    }
    out
}

// ---- picture ----

/// The picture, fitted into the widget; transparent until the first frame
pub fn video<'a>(sh: &Arc<Shared>) -> Element<'a, Msg> {
    shader::Shader::new(Video(sh.clone())).width(Length::Fill).height(Length::Fill).into()
}

struct Video(Arc<Shared>);

impl shader::Program<Msg> for Video {
    type State = ();
    type Primitive = Picture;

    fn update(&self, _: &mut (), e: &iced::Event, _: Rectangle, _: mouse::Cursor) -> Option<shader::Action<Msg>> {
        let iced::Event::Window(window::Event::RedrawRequested(_)) = e else { return None };
        match self.0.tick(Instant::now()) {
            Tick::Still => None,
            Tick::Runs => Some(shader::Action::request_redraw()),
            Tick::Ended => Some(shader::Action::publish(Msg::Gl(crate::gallery_view::GMsg::Ended))),
            Tick::Broken => Some(shader::Action::publish(Msg::Gl(crate::gallery_view::GMsg::Broken))),
        }
    }

    fn draw(&self, _: &(), _: mouse::Cursor, _: Rectangle) -> Picture {
        Picture(self.0.clone())
    }
}

#[derive(Debug)]
pub struct Picture(Arc<Shared>);

pub struct Pipeline {
    pipe: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    ubuf: wgpu::Buffer,
    srgb: bool,
    tex: Option<Planes>,
    used: bool,
}

/// Brightness and color of a frame, and which frame it is
struct Planes {
    size: (u32, u32),
    y: wgpu::Texture,
    uv: wgpu::Texture,
    bind: wgpu::BindGroup,
    of: Option<(usize, u64)>,
}

const SHADER: &str = r#"
struct U { rect: vec4<f32>, bt709: f32, srgb: f32, pad: vec2<f32> };
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var ty: texture_2d<f32>;
@group(0) @binding(2) var tc: texture_2d<f32>;
@group(0) @binding(3) var s: sampler;
struct V { @builtin(position) p: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let c = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    var v: V;
    v.p = vec4<f32>(mix(u.rect.xy, u.rect.zw, c), 0.0, 1.0);
    v.uv = c;
    return v;
}
@fragment fn fs(v: V) -> @location(0) vec4<f32> {
    let y = (textureSample(ty, s, v.uv).r - 16.0 / 255.0) * 255.0 / 219.0;
    let c = (textureSample(tc, s, v.uv).rg - 128.0 / 255.0) * 255.0 / 224.0;
    let hd = vec3<f32>(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x);
    let sd = vec3<f32>(y + 1.402 * c.y, y - 0.3441 * c.x - 0.7141 * c.y, y + 1.772 * c.x);
    let rgb = clamp(mix(sd, hd, u.bt709), vec3<f32>(0.0), vec3<f32>(1.0));
    let lin = select(pow((rgb + 0.055) / 1.055, vec3<f32>(2.4)), rgb / 12.92, rgb <= vec3<f32>(0.04045));
    return vec4<f32>(mix(rgb, lin, u.srgb), 1.0);
}
"#;

impl shader::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, _: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("player"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("player"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                tex(1),
                tex(2),
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("player"), bind_group_layouts: &[&layout], push_constant_ranges: &[] });
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("player"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview: None,
            cache: None,
        });
        Pipeline {
            pipe,
            layout,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() }),
            ubuf: device.create_buffer(&wgpu::BufferDescriptor { label: Some("player"), size: 32, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }),
            srgb: format.is_srgb(),
            tex: None,
            used: false,
        }
    }

    fn trim(&mut self) {
        if !self.used {
            self.tex = None;
        }
        self.used = false;
    }
}

impl Pipeline {
    fn planes(&self, device: &wgpu::Device, size: (u32, u32)) -> Planes {
        let make = |format, w, h| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("player"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let (y, uv) = (make(wgpu::TextureFormat::R8Unorm, size.0, size.1), make(wgpu::TextureFormat::Rg8Unorm, size.0 / 2, size.1 / 2));
        let (vy, vuv) = (y.create_view(&Default::default()), uv.create_view(&Default::default()));
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("player"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&vy) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&vuv) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        Planes { size, y, uv, bind, of: None }
    }
}

/// Biggest rectangle of the given proportions in the middle of b
fn fit(b: Rectangle, w: f32, h: f32) -> Rectangle {
    let k = (b.width / w).min(b.height / h);
    let (w, h) = (w * k, h * k);
    Rectangle { x: b.x + (b.width - w) / 2.0, y: b.y + (b.height - h) / 2.0, width: w, height: h }
}

impl shader::Primitive for Picture {
    type Pipeline = Pipeline;

    fn prepare(&self, p: &mut Pipeline, device: &wgpu::Device, queue: &wgpu::Queue, bounds: &Rectangle, viewport: &Viewport) {
        let st = lock(&self.0.st);
        let Some(cur) = &st.cur else { return };
        p.used = true;
        let i = &self.0.info;
        let r = fit(*bounds * viewport.scale_factor() as f32, i.w as f32, i.h as f32);
        let (tw, th) = (viewport.physical_width() as f32, viewport.physical_height() as f32);
        let (x, y) = (|v: f32| v.round() / tw * 2.0 - 1.0, |v: f32| 1.0 - v.round() / th * 2.0);
        let u = [x(r.x), y(r.y), x(r.x + r.width), y(r.y + r.height), i.bt709 as u8 as f32, p.srgb as u8 as f32, 0.0, 0.0];
        queue.write_buffer(&p.ubuf, 0, bytemuck::cast_slice(&u));

        // the frame may still be of the size before a change of quality
        let size = if cur.data.len() == (st.size.0 * st.size.1 * 3 / 2) as usize { st.size } else { return };
        if p.tex.as_ref().is_none_or(|t| t.size != size) {
            p.tex = Some(p.planes(device, size));
        }
        let Some(t) = &mut p.tex else { return };
        let of = Some((Arc::as_ptr(&self.0) as usize, st.cur_id));
        if t.of == of {
            return;
        }
        t.of = of;
        let (luma, chroma) = cur.data.split_at((size.0 * size.1) as usize);
        for (tex, data, w, h) in [(&t.y, luma, size.0, size.1), (&t.uv, chroma, size.0 / 2, size.1 / 2)] {
            queue.write_texture(
                tex.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.0), rows_per_image: None },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        }
    }

    fn render(&self, p: &Pipeline, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, clip: &Rectangle<u32>) {
        // a texture left from another clip isn't shown
        let Some(t) = p.tex.as_ref().filter(|t| t.of.is_some_and(|o| o.0 == Arc::as_ptr(&self.0) as usize)) else { return };
        if clip.width == 0 || clip.height == 0 {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("player"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_scissor_rect(clip.x, clip.y, clip.width, clip.height);
        pass.set_pipeline(&p.pipe);
        pass.set_bind_group(0, &t.bind, &[]);
        pass.draw(0..4, 0..1);
    }
}

// ---- controls over the picture ----

/// Click: pause, double click: full screen, the bar at the bottom: position, volume
pub fn controls<'a>(sh: &Arc<Shared>, full: bool) -> Element<'a, Msg> {
    canvas::Canvas::new(Controls { sh: sh.clone(), full }).width(Length::Fill).height(Length::Fill).into()
}

struct Controls {
    sh: Arc<Shared>,
    full: bool,
}

#[derive(Default, PartialEq, Clone, Copy, Debug)]
enum Part {
    #[default]
    Picture,
    Play,
    Line,
    Sound,
    Volume,
    Full,
}

#[derive(Default)]
struct Hands {
    drag: Option<Part>,
    moved: Option<Instant>,
    clicked: Option<Instant>,
}

const PAD: f32 = 18.0;
const VOL_W: f32 = 74.0;
/// the controls go away this long after the last move of the mouse
const IDLE: f32 = 2.0;

/// Left edge of the volume line; the speaker is left of it, the full screen button right
fn vol_x(w: f32) -> f32 {
    w - PAD - 34.0 - VOL_W
}

fn part_at(p: Point, s: Size) -> Part {
    let (x, up) = (p.x, s.height - p.y);
    match up {
        u if u > 58.0 => Part::Picture,
        u if u > 36.0 => Part::Line,
        _ if x < PAD + 28.0 => Part::Play,
        _ if x > s.width - PAD - 24.0 => Part::Full,
        _ if x > vol_x(s.width) - 6.0 => Part::Volume,
        _ if x > vol_x(s.width) - 34.0 => Part::Sound,
        _ => Part::Picture,
    }
}

fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

impl Controls {
    /// The mouse pressed or dragged over the position or volume line
    fn drag(&self, part: Part, x: f32, w: f32) {
        match part {
            Part::Line => self.sh.seek(((x - PAD) / (w - PAD * 2.0)).clamp(0.0, 1.0) as f64 * self.sh.info.secs),
            Part::Volume => {
                MUTED.store(false, Ordering::Relaxed);
                VOLUME.store(((x - vol_x(w)) / VOL_W).clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
            }
            _ => {}
        }
    }

    /// 1 the controls are shown, 0 gone
    fn seen(&self, h: &Hands) -> f32 {
        if h.drag.is_some() || !lock(&self.sh.st).play {
            return 1.0;
        }
        h.moved.map_or(0.0, |m| ((IDLE - m.elapsed().as_secs_f32()) / 0.3).clamp(0.0, 1.0))
    }
}

impl canvas::Program<Msg> for Controls {
    type State = Hands;

    fn update(&self, h: &mut Hands, e: &iced::Event, b: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<Msg>> {
        let iced::Event::Mouse(e) = e else { return None };
        let redraw = || Some(canvas::Action::request_redraw());
        match e {
            mouse::Event::CursorMoved { .. } => {
                if let (Some(part), Some(p)) = (h.drag, cursor.position()) {
                    self.drag(part, p.x - b.x, b.width);
                    return redraw();
                }
                cursor.position_in(b)?;
                h.moved = Some(Instant::now());
                redraw()
            }
            mouse::Event::CursorLeft => {
                h.moved = None;
                None
            }
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let p = cursor.position_in(b)?;
                let part = part_at(p, b.size());
                let msg = |m| Some(canvas::Action::publish(Msg::Gl(m)).and_capture());
                use crate::gallery_view::GMsg;
                match part {
                    Part::Line | Part::Volume => {
                        h.drag = Some(part);
                        if part == Part::Line {
                            self.sh.hold(true);
                        }
                        self.drag(part, p.x, b.width);
                        redraw().map(canvas::Action::and_capture)
                    }
                    Part::Sound => {
                        MUTED.fetch_xor(true, Ordering::Relaxed);
                        redraw().map(canvas::Action::and_capture)
                    }
                    Part::Full => msg(GMsg::Full),
                    Part::Play => msg(GMsg::Play),
                    Part::Picture => {
                        // the first click has paused, the second one of a double click plays on
                        let double = h.clicked.take().is_some_and(|t| t.elapsed() < Duration::from_millis(350));
                        if double {
                            let on = lock(&self.sh.st).play;
                            self.sh.set_play(!on);
                            return msg(GMsg::Full);
                        }
                        h.clicked = Some(Instant::now());
                        msg(GMsg::Play)
                    }
                }
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                if h.drag.take()? == Part::Line {
                    self.sh.hold(false);
                }
                h.moved = Some(Instant::now());
                redraw()
            }
            mouse::Event::WheelScrolled { delta } => {
                cursor.position_in(b)?;
                let (mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. }) = delta;
                let v = f32::from_bits(VOLUME.load(Ordering::Relaxed)) + 0.05 * y.signum();
                VOLUME.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                h.moved = Some(Instant::now());
                redraw().map(canvas::Action::and_capture)
            }
            _ => None,
        }
    }

    fn draw(&self, h: &Hands, r: &Renderer, _: &Theme, b: Rectangle, cursor: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(r, b.size());
        let (w, ht) = (b.width, b.height);
        let (play, waiting, ended) = {
            let st = lock(&self.sh.st);
            (st.play, st.waiting, st.ended)
        };
        let white = |a: f32| fade(Color::WHITE, a);
        if waiting.is_some_and(|t| t.elapsed() > Duration::from_millis(400)) {
            f.fill_text(canvas::Text {
                content: t!("loading...").to_string(),
                position: Point::new(w / 2.0, ht / 2.0),
                color: white(0.9),
                size: 13.0.into(),
                font: MONO_B,
                align_x: iced::advanced::text::Alignment::Center,
                align_y: iced::alignment::Vertical::Center,
                ..Default::default()
            });
        }
        let a = self.seen(h);
        if a <= 0.0 {
            return vec![f.into_geometry()];
        }
        let over = cursor.position_in(b).map(|p| part_at(p, b.size()));
        let lit = |p: Part| if over == Some(p) || h.drag == Some(p) { 1.0 } else { 0.0 };
        let shade = canvas::gradient::Linear::new(Point::new(0.0, ht - 96.0), Point::new(0.0, ht))
            .add_stop(0.0, Color::TRANSPARENT)
            .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.8 * a));
        f.fill_rectangle(Point::new(0.0, ht - 96.0), Size::new(w, 96.0), shade);

        // position
        let line = |f: &mut Frame, x: f32, y: f32, len: f32, p: f32, l: f32| {
            let t = 4.0 + 2.0 * l;
            f.fill(&Path::rounded_rectangle(Point::new(x, y - t / 2.0), Size::new(len, t), (t / 2.0).into()), white(0.25 * a));
            f.fill(&Path::rounded_rectangle(Point::new(x, y - t / 2.0), Size::new((len * p).max(t), t), (t / 2.0).into()), ca(ACC, a));
            f.fill(&Path::circle(Point::new(x + len * p, y), 5.0 + 2.0 * l), white(a));
        };
        let secs = self.sh.info.secs.max(0.01);
        let pos = self.sh.pos();
        line(&mut f, PAD, ht - 46.0, w - PAD * 2.0, (pos / secs) as f32, lit(Part::Line));

        // play, pause or once again
        let y = ht - 19.0;
        let c = white((0.8 + 0.2 * lit(Part::Play)) * a);
        if play {
            for x in [PAD + 1.0, PAD + 8.0] {
                f.fill_rectangle(Point::new(x, y - 7.0), Size::new(4.0, 14.0), c);
            }
        } else if ended {
            f.stroke(&Path::new(|p| p.arc(canvas::path::Arc { center: Point::new(PAD + 7.0, y), radius: 6.0, start_angle: iced::Radians(-0.9), end_angle: iced::Radians(4.4) })), Stroke::default().with_width(2.0).with_color(c));
            f.fill(&triangle(Point::new(PAD + 14.5, y - 8.5), Point::new(PAD + 14.5, y - 1.5), Point::new(PAD + 7.5, y - 3.0)), c);
        } else {
            f.fill(&triangle(Point::new(PAD + 1.0, y - 8.0), Point::new(PAD + 14.0, y), Point::new(PAD + 1.0, y + 8.0)), c);
        }
        f.fill_text(canvas::Text {
            content: format!("{} / {}", clock(pos), clock(secs)),
            position: Point::new(PAD + 30.0, y),
            color: white(0.9 * a),
            size: 12.0.into(),
            font: MONO_B,
            align_y: iced::alignment::Vertical::Center,
            ..Default::default()
        });

        // sound
        let v = if MUTED.load(Ordering::Relaxed) { 0.0 } else { f32::from_bits(VOLUME.load(Ordering::Relaxed)) };
        let x = vol_x(w);
        let c = white((0.8 + 0.2 * lit(Part::Sound)) * a);
        f.fill(&Path::new(|p| {
            p.move_to(Point::new(x - 28.0, y - 3.0));
            for (dx, dy) in [(-24.0, -3.0), (-18.0, -8.0), (-18.0, 8.0), (-24.0, 3.0), (-28.0, 3.0)] {
                p.line_to(Point::new(x + dx, y + dy));
            }
            p.close();
        }), c);
        let thin = |c| Stroke::default().with_width(1.6).with_color(c);
        if v > 0.0 {
            f.stroke(&Path::new(|p| p.arc(canvas::path::Arc { center: Point::new(x - 17.0, y), radius: 4.5, start_angle: iced::Radians(-0.9), end_angle: iced::Radians(0.9) })), thin(c));
        } else {
            for s in [-1.0, 1.0] {
                f.stroke(&Path::line(Point::new(x - 14.0, y - 3.0 * s), Point::new(x - 8.0, y + 3.0 * s)), thin(c));
            }
        }
        line(&mut f, x, y, VOL_W, v, lit(Part::Volume));

        // full screen: four corners, turned inside out when it's on
        let c = white((0.8 + 0.2 * lit(Part::Full)) * a);
        let m = Point::new(w - PAD - 7.0, y);
        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let (o, i) = if self.full { (2.5, 7.0) } else { (7.0, 2.5) };
            f.stroke(&Path::new(|p| {
                p.move_to(Point::new(m.x + sx * i, m.y + sy * o));
                p.line_to(Point::new(m.x + sx * o, m.y + sy * o));
                p.line_to(Point::new(m.x + sx * o, m.y + sy * i));
            }), Stroke::default().with_width(2.0).with_color(c));
        }
        vec![f.into_geometry()]
    }

    fn mouse_interaction(&self, h: &Hands, b: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        match cursor.position_in(b) {
            _ if h.drag.is_some() => mouse::Interaction::Pointer,
            Some(_) if self.seen(h) <= 0.0 => mouse::Interaction::Hidden,
            Some(p) if part_at(p, b.size()) != Part::Picture => mouse::Interaction::Pointer,
            _ => mouse::Interaction::default(),
        }
    }
}

fn triangle(a: Point, b: Point, c: Point) -> Path {
    Path::new(|p| {
        p.move_to(a);
        p.line_to(b);
        p.line_to(c);
        p.close();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'a, b.mp4':\n  Duration: 00:01:26.47, start: 0.000000, bitrate: 62471 kb/s\n  \
        Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(tv, progressive), 1706x960 [SAR 1:1 DAR 853:480], 62320 kb/s, 120 fps, 120 tbr, 15360 tbn (default)\n  \
        Stream #0:1[0x2](und): Audio: aac (LC) (mp4a / 0x6134706D), 48000 Hz, stereo, fltp, 192 kb/s (default)\n";

    #[test]
    fn file_info() {
        let i = parse_info(LOG).unwrap();
        assert_eq!(i, Info { w: 1706, h: 960, fps: 120.0, secs: 86.47, bt709: false, sound: true });
        let i = parse_info(&LOG.replace("(tv, ", "(tv, bt709, ").replace(" 120 fps,", "").replace("Audio", "Data")).unwrap();
        assert!(i.bt709 && !i.sound && i.fps == 120.0);
        assert!(parse_info("a.mp4: Invalid data found when processing input").is_none());
    }

    #[test]
    fn output_is_no_more_than_needed() {
        let i = Info { w: 3840, h: 2160, fps: 240.0, secs: 1.0, bt709: true, sound: false };
        assert_eq!(output(&i, 0), (1920, 1080, 120.0));
        assert_eq!(output(&i, 1), (1920, 1080, 60.0));
        assert_eq!(output(&i, 2), (1280, 720, 60.0));
        assert_eq!(output(&Info { w: 1706, h: 961, fps: 59.94, ..i }, 0), (1706, 960, 59.94));
    }

    #[test]
    fn sound_follows_the_clock() {
        let pcm: Vec<i16> = (0..20_000).flat_map(|i| [i as i16, -(i as i16)]).collect();
        let mut f = Follow { at: 0, gain: 1.0 };
        let mut last = (0.0, 0.0);
        f.fill(&pcm, 1000.0, Some(500), 1.0, 10, |_, l, r| last = (l, r));
        assert_eq!((f.at, last), (510, (509.0 / 32768.0, -509.0 / 32768.0)));
        // a few milliseconds apart: plays on without a jump
        f.fill(&pcm, 1000.0, Some(530), 1.0, 10, |_, _, _| {});
        assert_eq!(f.at, 520);
        // pause: fades out and stays there
        f.fill(&pcm, 1000.0, None, 1.0, 100, |_, l, r| last = (l, r));
        assert!(last == (0.0, 0.0) && f.at < 530, "{}", f.at);
        // past the end: silence
        f.fill(&pcm, 1000.0, Some(1 << 40), 1.0, 5, |_, l, r| assert_eq!((l, r), (0.0, 0.0)));
    }

    #[test]
    fn controls_have_their_places() {
        let s = Size::new(900.0, 506.0);
        let at = |x: f32, up: f32| part_at(Point::new(x, 506.0 - up), s);
        assert_eq!((at(25.0, 19.0), at(450.0, 46.0), at(450.0, 300.0), at(200.0, 19.0)), (Part::Play, Part::Line, Part::Picture, Part::Picture));
        assert_eq!((at(vol_x(900.0) - 22.0, 19.0), at(vol_x(900.0) + 30.0, 19.0), at(875.0, 19.0)), (Part::Sound, Part::Volume, Part::Full));
        let r = fit(Rectangle { x: 10.0, y: 0.0, width: 900.0, height: 500.0 }, 1080.0, 1920.0);
        assert!((r.height - 500.0).abs() < 0.01 && (r.width - 281.25).abs() < 0.01 && (r.x - 319.375).abs() < 0.01);
    }

    /// Plays a real clip without a window: PLAYER_CLIP=<mp4> PLAYER_FF=<ffmpeg.exe> cargo test player -- --ignored --nocapture
    #[test]
    #[ignore]
    fn plays_a_clip() {
        let (ff, path) = (PathBuf::from(std::env::var("PLAYER_FF").unwrap()), std::env::var("PLAYER_CLIP").unwrap());
        let info = probe(&ff, &path).unwrap();
        MUTED.store(true, Ordering::Relaxed);
        let t0 = Instant::now();
        let p = Player::new(ff, path, info);
        // redraws as on a 144 Hz monitor
        let run = |secs: f64| {
            let (t, mut first, mut worst, mut end) = (Instant::now(), None, 0.0f64, Tick::Still);
            while t.elapsed().as_secs_f64() < secs {
                end = p.sh.tick(Instant::now());
                assert_ne!(end, Tick::Broken);
                let st = lock(&p.sh.st);
                if st.waiting.is_none() {
                    first.get_or_insert(t.elapsed());
                    let runs = lock(&p.sh.clock).since.is_some();
                    if let Some(c) = st.cur.as_ref().filter(|_| runs) {
                        worst = worst.max(p.sh.pos() - c.at);
                    }
                }
                drop(st);
                if end == Tick::Ended {
                    break;
                }
                std::thread::sleep(Duration::from_micros(6900));
            }
            (first, worst, end)
        };
        println!("{info:?}, opened in {:?}", t0.elapsed());
        println!("play: {:?}", run(4.0));
        let mut waits = Vec::new();
        for k in 1..8 {
            p.sh.seek(info.secs * (k as f64 * 0.37).fract());
            waits.push(run(0.8).0);
        }
        println!("seeks: {waits:?}");
        p.toggle();
        let at = p.sh.pos();
        run(0.3);
        assert_eq!(p.sh.pos(), at);
        p.toggle();
        p.sh.seek(info.secs - 1.0);
        let end = run(3.0);
        println!("end: {end:?}");
        assert_eq!(end.2, Tick::Ended);
        assert!(!p.playing());
        p.toggle();
        run(0.8);
        assert!(p.sh.pos() < 1.0);
        let st = lock(&p.sh.st);
        println!("{} frames shown, {} skipped, {} stalls, level {}", st.shown, st.skipped, st.stalls, st.level);
    }
}
