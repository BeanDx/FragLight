//! Recordings in and out through ffmpeg.
use crate::{Cam, Event, Light, jumped, want};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

pub struct Input<'a> {
    pub ff: &'a Path,
    /// with the interface, without it, and the depth
    pub screen: &'a Path,
    pub clean: &'a Path,
    pub depth: &'a Path,
    /// camera at every frame of the recording
    pub cams: &'a [Cam],
    pub events: &'a [Event],
    pub fps: u32,
    /// every which frame is taken
    pub step: u32,
    /// how ffmpeg encodes the result
    pub enc: &'a [String],
}

/// How many frames came out and seconds it took
#[derive(Debug, Clone, Copy)]
pub struct Made {
    pub frames: usize,
    pub secs: f64,
}

fn ffmpeg(ff: &Path) -> Command {
    let mut c = Command::new(ff);
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

/// Frames of a file one after another, read on its own thread
fn feed(i: &Input, file: &Path, (w, h): (u32, u32), gray: bool) -> Result<Receiver<Vec<u8>>, String> {
    let pick = if i.step > 1 { format!("select=not(mod(n\\,{})),", i.step) } else { String::new() };
    let (fmt, flags, size) = if gray { ("gray", "neighbor", w * h) } else { ("yuv420p", "lanczos", w * h * 3 / 2) };
    let mut c = ffmpeg(i.ff);
    c.arg("-i").arg(file).args(["-an", "-fps_mode", "passthrough", "-vf", &format!("{pick}scale={w}:{h}:flags={flags}"), "-pix_fmt", fmt, "-f", "rawvideo", "-"]);
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?;
    let mut pipe = child.stdout.take().ok_or("no pipe")?;
    let (tx, rx) = sync_channel(4);
    std::thread::spawn(move || {
        loop {
            let mut b = vec![0u8; size as usize];
            if pipe.read_exact(&mut b).is_err() || tx.send(b).is_err() {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    });
    Ok(rx)
}

/// A video that is being written
struct Sink {
    child: Child,
    to: Option<SyncSender<Vec<u8>>>,
    hand: Option<std::thread::JoinHandle<bool>>,
}

impl Sink {
    fn open(i: &Input, file: &Path, (w, h): (u32, u32)) -> Result<Sink, String> {
        let mut c = ffmpeg(i.ff);
        c.args(["-y", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", &format!("{w}x{h}"), "-r", &(i.fps / i.step).to_string(), "-i", "-"]).args(i.enc).arg(file);
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?;
        let mut pipe = child.stdin.take().ok_or("no pipe")?;
        let (to, rx) = sync_channel::<Vec<u8>>(4);
        let hand = std::thread::spawn(move || rx.into_iter().all(|b| pipe.write_all(&b).is_ok()));
        Ok(Sink { child, to: Some(to), hand: Some(hand) })
    }

    fn put(&self, b: Vec<u8>) -> Result<(), String> {
        self.to.as_ref().and_then(|t| t.send(b).ok()).ok_or_else(|| "the encoder stopped".into())
    }

    fn end(mut self) -> Result<(), String> {
        drop(self.to.take());
        let wrote = self.hand.take().is_some_and(|h| h.join().unwrap_or(false));
        let ok = self.child.wait().is_ok_and(|s| s.success());
        if wrote && ok { Ok(()) } else { Err("the encoder failed".into()) }
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        drop(self.to.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Light {
    /// Writes the recording in the new light to `out`, and without the interface to `bare`
    pub fn run(&mut self, i: &Input, out: &Path, bare: Option<&Path>, on: &dyn Fn(f64), stop: &dyn Fn() -> bool) -> Result<Made, String> {
        let t = std::time::Instant::now();
        let size = (self.w, self.h);
        let step = i.step.max(1);
        let first = i.cams.first().ok_or("no camera")?;
        let (screens, cleans, depths) = (feed(i, i.screen, size, false)?, feed(i, i.clean, size, false)?, feed(i, i.depth, size, true)?);
        let mut sinks = vec![Sink::open(i, out, size)?];
        if let Some(b) = bare.filter(|_| self.bare) {
            sinks.push(Sink::open(i, b, size)?);
        }
        let len = (self.w * self.h * 3 / 2) as usize;
        let put = |v: Vec<u8>| -> Result<(), String> {
            if sinks.len() == 1 && v.len() == len {
                return sinks[0].put(v);
            }
            sinks.iter().zip(v.chunks_exact(len)).try_for_each(|(s, b)| s.put(b.to_vec()))
        };
        let dt = step as f32 / i.fps as f32;
        let (mut n, mut eye, mut old) = (0usize, 1.0f32, None::<(Cam, glam::Mat4)>);
        while let Ok(screen) = screens.recv() {
            if stop() {
                return Err("stopped".into());
            }
            // the last frame of one file may be missing
            let (Ok(clean), Ok(depth)) = (cleans.recv(), depths.recv()) else { break };
            let cam = i.cams[(n * step as usize).min(i.cams.len() - 1)];
            let to = want(&clean[..(self.w * self.h) as usize]);
            let before = old.filter(|(c, _)| !jumped(c, &cam));
            eye = if before.is_none() { to } else { eye + (to - eye) * (dt / 0.6).min(1.0) };
            let (u, lights, puffs) = self.numbers(&cam, first.time, n, i.events, eye, before.map(|(_, vp)| (vp, 1.0 - (-dt / 0.25).exp())));
            old = Some((cam, u.vp));
            if let Some(v) = self.gpu.frame(&u, &lights, &puffs, &clean, &screen, &depth)? {
                put(v)?;
            }
            n += 1;
            if n % 30 == 0 {
                on((n as f64 * step as f64 / i.cams.len() as f64).min(1.0));
            }
        }
        while let Some(v) = self.gpu.done()? {
            put(v)?;
        }
        if n == 0 {
            return Err("the recording is empty".into());
        }
        sinks.into_iter().try_for_each(Sink::end)?;
        Ok(Made { frames: n, secs: t.elapsed().as_secs_f64() })
    }
}
