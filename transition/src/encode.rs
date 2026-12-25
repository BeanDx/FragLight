// ffmpeg: reads the sound of the games and writes the finished video.
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread::JoinHandle;

fn command(ffmpeg: &Path) -> Command {
    let mut c = Command::new(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    c.args(["-v", "error", "-y"]);
    c
}

fn failed(what: &str, stderr: &str) -> String {
    match stderr.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(l) => format!("ffmpeg {what}: {}", l.trim()),
        None => format!("ffmpeg {what}"),
    }
}

/// a sound file as stereo samples
pub fn samples(ffmpeg: &Path, file: &Path, rate: u32) -> Result<Vec<f32>, String> {
    let mut c = command(ffmpeg);
    c.arg("-i").arg(file).args(["-f", "f32le", "-ac", "2", "-ar", &rate.to_string(), "-"]);
    let o = c.stdin(Stdio::null()).output().map_err(|e| format!("cannot start ffmpeg: {e}"))?;
    if !o.status.success() {
        return Err(failed(&format!("cannot read {}", file.display()), &String::from_utf8_lossy(&o.stderr)));
    }
    Ok(o.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// Codec of the sound: a .mov is a piece that gets glued to others, its sound isn't packed yet
pub fn sound_codec(out: &Path) -> &'static [&'static str] {
    if out.extension().is_some_and(|e| e == "mov") { &["-c:a", "pcm_s16le"] } else { &["-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"] }
}

/// Takes the frames of the clip one after another. Dropped without `finish`, it stops ffmpeg.
pub struct Encoder {
    child: Child,
    input: Option<ChildStdin>,
    errors: Option<JoinHandle<String>>,
    rgb: Vec<u8>,
}

impl Encoder {
    /// `size` of the frames; the video gets `out_size`, the codec comes from `codec`
    pub fn start(
        ffmpeg: &Path,
        size: (usize, usize),
        fps: f32,
        out_size: (u32, u32),
        sound: &Path,
        codec: &[String],
        out: &Path,
    ) -> Result<Encoder, String> {
        let scale = if (size.0 as u32, size.1 as u32) == out_size {
            String::new()
        } else {
            format!("scale={}:{}:flags=lanczos,", out_size.0, out_size.1)
        };
        let filter = format!("{scale}setsar=1,scale=out_color_matrix=bt709:out_range=tv,format=yuv420p");
        let fps = fps.to_string();
        let mut c = command(ffmpeg);
        c.args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{}x{}", size.0, size.1)]);
        c.args(["-framerate", &fps, "-i", "-", "-i"]).arg(sound);
        c.args(["-map", "0:v", "-map", "1:a", "-vf", &filter, "-r", &fps]).args(codec);
        c.args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"]);
        c.args(sound_codec(out)).arg("-shortest").arg(out);
        c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| format!("cannot start ffmpeg: {e}"))?;
        let input = child.stdin.take();
        let errors = child.stderr.take().map(|mut e| {
            std::thread::spawn(move || {
                let mut s = vec![];
                let _ = e.read_to_end(&mut s);
                String::from_utf8_lossy(&s).into_owned()
            })
        });
        Ok(Encoder { child, input, errors, rgb: vec![] })
    }

    pub fn frame(&mut self, rgba: &[u8]) -> Result<(), String> {
        self.rgb.clear();
        self.rgb.extend(rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]));
        let input = self.input.as_mut().ok_or("the video is already finished")?;
        if input.write_all(&self.rgb).is_err() {
            return self.end().and(Err("ffmpeg stopped too early".into()));
        }
        Ok(())
    }

    fn end(&mut self) -> Result<(), String> {
        drop(self.input.take());
        let status = self.child.wait().map_err(|e| format!("ffmpeg was lost: {e}"))?;
        let errors = self.errors.take().and_then(|t| t.join().ok()).unwrap_or_default();
        if status.success() { Ok(()) } else { Err(failed("cannot write the video", &errors)) }
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.end()
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if self.input.take().is_some() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
