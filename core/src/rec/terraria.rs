// Sounds and music of the Pixel world from the player's own Terraria. Those files belong to its authors,
// so the app ships its own set (res/pixel) and only reads the real ones where the game is installed:
// they are converted once into the app's data folder and used from there. Terraria itself is never changed.
// Whatever can't be read (another version, a missing file) is played from the app's own set.
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Goes up when the conversion changes, so that old converted files are made again
const VERSION: u32 = 2;
const STEAM_REL: &str = r"steamapps\common\Terraria";
const RATE: u32 = 44_100;

static READY: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Folder with the converted sounds, if unpack() has found the game. Quick, fine for the UI thread
pub fn ready() -> Option<PathBuf> {
    READY.lock().unwrap().clone()
}

/// Finds Terraria and converts its sounds if that hasn't been done yet. Takes a second or two the first time
pub fn unpack() -> Option<PathBuf> {
    // the Effects step and a render may ask at the same moment
    static WORK: Mutex<()> = Mutex::new(());
    let _one = WORK.lock().unwrap();
    let out = crate::util::data_dir().join("pixel").join("terraria");
    // slower ways to look come last and only if the ones before them gave nothing
    let ways: [fn() -> Vec<PathBuf>; 4] = [chosen, || crate::steam::find_file(STEAM_REL).into_iter().collect(), installed, by_name];
    let found = ways.iter().flat_map(|w| w()).filter_map(|d| content_of(&d)).any(|content| match convert_new(&content, &out) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("terraria sounds: {}: {e}", content.display());
            false
        }
    });
    let dir = found.then_some(out);
    *READY.lock().unwrap() = dir.clone();
    dir
}

// ---- where the game is ----

fn chosen_file() -> PathBuf {
    crate::util::data_dir().join("pixel").join("terraria_folder.txt")
}

/// The folder the player has shown
fn chosen() -> Vec<PathBuf> {
    fs::read_to_string(chosen_file()).map(|s| vec![PathBuf::from(s.trim())]).unwrap_or_default()
}

/// Remembers the folder with the game. false: there are no sounds of Terraria in it
pub fn choose(dir: &Path) -> bool {
    if content_of(dir).is_none() {
        return false;
    }
    let f = chosen_file();
    let _ = fs::create_dir_all(f.parent().unwrap_or(Path::new(".")));
    fs::write(f, dir.to_string_lossy().as_bytes()).is_ok()
}

/// The game's Content folder: it may be asked for by the game's folder, by the one around it or by itself.
/// Any copy of the game will do, what counts is the files
fn content_of(dir: &Path) -> Option<PathBuf> {
    let good = |c: &Path| c.join("Wave Bank.xwb").is_file() && c.join("Sounds").join("Item_11.xnb").is_file();
    if dir.as_os_str().is_empty() {
        return None;
    }
    [dir.join("Content"), dir.to_path_buf()].into_iter().find(|c| good(c)).or_else(|| folders(dir).into_iter().map(|d| d.join("Content")).find(|c| good(c)))
}

fn folders(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default()
}

/// Folders of installed programs: GOG games, then everything Windows can uninstall
#[cfg(windows)]
fn installed() -> Vec<PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    const UNINSTALL: &str = r"Microsoft\Windows\CurrentVersion\Uninstall";
    [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\GOG.com\Games".to_string(), "path"),
        (HKEY_LOCAL_MACHINE, format!(r"SOFTWARE\{UNINSTALL}"), "InstallLocation"),
        (HKEY_LOCAL_MACHINE, format!(r"SOFTWARE\WOW6432Node\{UNINSTALL}"), "InstallLocation"),
        (HKEY_CURRENT_USER, format!(r"Software\{UNINSTALL}"), "InstallLocation"),
    ]
    .iter()
    .flat_map(|(root, key, value)| subkey_values(*root, key, value))
    .map(|p| PathBuf::from(p.trim().trim_matches('"')))
    // only the folder itself: looking inside every program would be slow
    .filter(|p| p.join("Content").is_dir())
    .collect()
}
#[cfg(not(windows))]
fn installed() -> Vec<PathBuf> {
    Vec::new()
}

/// The same text value of every subkey. Read as UTF-16, so folders in any language come out right
#[cfg(windows)]
fn subkey_values(root: windows_sys::Win32::System::Registry::HKEY, key: &str, value: &str) -> Vec<String> {
    use windows_sys::Win32::System::Registry::{KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, value) = (wide(key), wide(value));
    let mut out = Vec::new();
    unsafe {
        let mut h = std::ptr::null_mut();
        if RegOpenKeyExW(root, key.as_ptr(), 0, KEY_READ, &mut h) != 0 {
            return out;
        }
        for i in 0.. {
            // a key's name is at most 255 characters
            let mut name = [0u16; 256];
            let mut n = name.len() as u32;
            let none = std::ptr::null_mut();
            if RegEnumKeyExW(h, i, name.as_mut_ptr(), &mut n, std::ptr::null(), none, std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
                break;
            }
            let mut text = [0u16; 1024];
            let mut bytes = size_of_val(&text) as u32;
            if RegGetValueW(h, name.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), text.as_mut_ptr().cast(), &mut bytes) == 0 {
                let len = text.iter().position(|&c| c == 0).unwrap_or(text.len());
                if len > 0 {
                    out.push(String::from_utf16_lossy(&text[..len]));
                }
            }
        }
        RegCloseKey(h);
    }
    out
}

/// Copies that were just unpacked somewhere: folders with "terraria" in the name, up to two levels deep on
/// the PC's own disks, on the desktop and in downloads
fn by_name() -> Vec<PathBuf> {
    let mut tops: Vec<PathBuf> = std::env::var_os("USERPROFILE").map(|u| ["Desktop", "Downloads"].map(|d| Path::new(&u).join(d)).to_vec()).unwrap_or_default();
    tops.extend(own_disks());
    tops.iter().flat_map(|t| named(t)).collect()
}

fn named(top: &Path) -> Vec<PathBuf> {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let ours = |p: &PathBuf| name(p).contains("terraria");
    let mut out = Vec::new();
    for d in folders(top) {
        if ours(&d) {
            out.push(d);
        } else if !name(&d).starts_with('$') && name(&d) != "windows" {
            out.extend(folders(&d).into_iter().filter(ours));
        }
    }
    out
}

/// Without network drives and flash drives: those may be slow or asleep
#[cfg(windows)]
fn own_disks() -> Vec<PathBuf> {
    const FIXED: u32 = 3;
    ('A'..='Z')
        .filter(|d| unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW([*d as u16, b':' as u16, b'\\' as u16, 0].as_ptr()) } == FIXED)
        .map(|d| PathBuf::from(format!(r"{d}:\")))
        .collect()
}
#[cfg(not(windows))]
fn own_disks() -> Vec<PathBuf> {
    Vec::new()
}

// ---- converted files ----

/// Skips the work if the folder was made from the same game files
fn convert_new(content: &Path, out: &Path) -> Result<(), String> {
    let bank = fs::metadata(content.join("Wave Bank.xwb")).map_err(|e| format!("Wave Bank.xwb: {e}"))?;
    let time = bank.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let stamp = format!("{VERSION} {} {time} {}", bank.len(), content.display());
    let mark = out.join("made_from.txt");
    if fs::read_to_string(&mark).is_ok_and(|s| s == stamp) {
        return Ok(());
    }
    let _ = fs::remove_dir_all(out);
    fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let shell = fs::read(super::pixel::res_dir().join("game").join("ak1.vsnd_c")).map_err(|e| format!("ak1.vsnd_c: {e}"))?;
    let (mut made, mut missing) = (0, Vec::new());
    for s in sounds(content) {
        let Some((pcm, rate)) = s.pcm else {
            missing.push(s.name);
            continue;
        };
        let game = game_sound(&shell, &pcm, rate).ok_or("unexpected ak1.vsnd_c")?;
        fs::write(out.join(format!("{}.vsnd_c", s.name)), game).map_err(|e| e.to_string())?;
        fs::write(out.join(format!("{}.wav", s.name)), wav(&pcm, 1, rate)).map_err(|e| e.to_string())?;
        made += 1;
    }
    for (name, size) in TRACKS {
        match track(&content.join("Wave Bank.xwb"), size) {
            Some((pcm, rate)) => {
                fs::write(out.join(format!("{name}.wav")), wav(&pcm, 2, rate)).map_err(|e| e.to_string())?;
                made += 1;
            }
            None => missing.push(name),
        }
    }
    if !missing.is_empty() {
        log::warn!("terraria sounds: not found {missing:?}, the app's own are used for them");
    }
    if made == 0 {
        return Err("nothing readable".into());
    }
    fs::write(mark, stamp).map_err(|e| e.to_string())
}

// ---- sound effects ----

struct Sound {
    name: &'static str,
    /// None: the game's file is missing or of another kind
    pcm: Option<(Vec<i16>, u32)>,
}

/// Every sound of the mode except silence: which effect it is, its pitch and loudness (dB).
/// Loudness is matched to the app's own set, the volume rules in res/pixel/game fit both
fn sounds(content: &Path) -> Vec<Sound> {
    let load = |name: &str, pitch: f64| -> Option<Vec<f64>> {
        let (x, rate) = effect(&fs::read(content.join("Sounds").join(format!("{name}.xnb"))).ok()?)?;
        let step = pitch * rate as f64 / RATE as f64;
        Some(resample(&x, step, (x.len() as f64 / step) as usize))
    };
    let shot = load("Item_11", 1.029);
    let pistol = load("Item_98", 1.037);
    let swing = load("Item_1", 1.041);
    let step = load("Run", 1.0);
    let hit = load("NPC_Hit_1", 1.0);
    // one footstep of CS2 is two quick steps here
    let steps = step.as_ref().map(|s| {
        let gap = (0.155 * RATE as f64) as usize;
        let mut two = vec![0.0; gap + s.len()];
        for (i, v) in s.iter().enumerate() {
            two[i] += v;
            two[gap + i] += v;
        }
        two
    });
    let make = |name, x: &Option<Vec<f64>>, db: f64, rate: u32| Sound { name, pcm: x.as_ref().map(|x| (finish(x, db, rate), rate)) };
    vec![
        make("ak1", &shot, 6.1, RATE),
        make("ak2", &shot, 6.1, RATE),
        make("ak3", &shot, 6.1, RATE),
        make("ak_far", &shot, 0.0, RATE),
        make("dg1", &pistol, 0.0, RATE),
        make("dg2", &pistol, 0.0, RATE),
        make("dg_far", &pistol, -6.0, RATE),
        make("hurt1", &load("Player_Hit_0", 1.0), 0.0, RATE),
        make("hurt2", &load("Player_Hit_1", 1.0), 0.0, RATE),
        make("hurt3", &load("Player_Hit_2", 1.0), 0.0, RATE),
        make("kill1", &load("NPC_Killed_1", 1.0), -8.0, RATE),
        make("swing1", &swing, 17.0, RATE),
        make("swing2", &swing, 17.0, RATE),
        make("swing_s", &swing, 17.0, RATE / 4),
        make("step1", &steps, 4.0, RATE),
        make("step_s", &step, 4.0, RATE / 2),
        make("chit", &hit, -12.0, RATE),
        make("chit_s", &hit, -12.0, RATE / 4),
    ]
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// An uncompressed XNB file with a 16-bit sound effect → mono samples and their rate
fn effect(b: &[u8]) -> Option<(Vec<f64>, u32)> {
    // "XNB", platform, version, flags (the top two bits: compressed), size, number of readers, reader's name
    if b.get(..3)? != b"XNB" || b.get(5)? & 0xc0 != 0 || *b.get(10)? != 1 {
        return None;
    }
    let len = *b.get(11)? as usize;
    if !b.get(12..12 + len)?.windows(17).any(|w| w == b"SoundEffectReader") {
        return None;
    }
    // reader's version, no shared resources, reader number; then the wave format and the samples
    let at = 12 + len + 6;
    let (kind, ch, rate, bits) = (u16_at(b, at + 4)?, u16_at(b, at + 6)? as usize, u32_at(b, at + 8)?, u16_at(b, at + 18)?);
    if kind != 1 || bits != 16 || ch == 0 || rate == 0 {
        return None;
    }
    let data = at + 4 + u32_at(b, at)? as usize;
    let pcm = b.get(data + 4..data + 4 + u32_at(b, data)? as usize)?;
    let mono = pcm.chunks_exact(2 * ch).map(|f| f.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]) as f64).sum::<f64>() / (ch as f64 * 32768.0));
    Some((mono.collect(), rate))
}

/// n samples taken every step of the source, straight lines in between
fn resample(x: &[f64], step: f64, n: usize) -> Vec<f64> {
    let at = |i: usize| x.get(i).or(x.last()).copied().unwrap_or(0.0);
    (0..n)
        .map(|i| {
            let p = i as f64 * step;
            let k = p as usize;
            at(k) + (at(k + 1) - at(k)) * (p - k as f64)
        })
        .collect()
}

/// Loudness and rate of a finished sound. What would be louder than the maximum is turned down
fn finish(x: &[f64], db: f64, rate: u32) -> Vec<i16> {
    let mut gain = 10f64.powf(db / 20.0);
    let peak = x.iter().fold(0.0f64, |m, v| m.max(v.abs())) * gain;
    if peak > 0.98 {
        gain *= 0.98 / peak;
    }
    let mut x: Vec<f64> = x.iter().map(|v| v * gain).collect();
    if rate != RATE {
        let at = |i: usize| x.get(i).copied().unwrap_or(0.0);
        let soft: Vec<f64> = (0..x.len()).map(|i| (at(i.wrapping_sub(1)) + at(i) + at(i + 1)) / 3.0).collect();
        let step = RATE as f64 / rate as f64;
        x = resample(&soft, step, (soft.len() as f64 / step) as usize);
    }
    x.iter().map(|v| (v * 32767.0) as i16).collect()
}

// ---- music ----

/// Our track → size of the recording in the wave bank. Tracks have no names there and their numbers may
/// move with an update, the size stays with the recording
const TRACKS: [(&str, u32); 2] = [("music_1", 3_241_420), ("music_2", 4_766_720)];
/// Average loudness of a track, as in the app's own ones
const TRACK_RMS: f64 = 0.1;

/// A stereo track of the wave bank → samples of both channels in turn and their rate
fn track(bank: &Path, size: u32) -> Option<(Vec<i16>, u32)> {
    let mut f = fs::File::open(bank).ok()?;
    let mut read = |at: u64, n: usize| -> Option<Vec<u8>> {
        let mut b = vec![0; n];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut b).ok()?;
        Some(b)
    };
    // "WBND", two versions, then offset and size of: bank info, list of recordings, two more, the data
    let head = read(0, 52)?;
    if &head[..4] != b"WBND" {
        return None;
    }
    let part = |i: usize| Some((u32_at(&head, 12 + i * 8)?, u32_at(&head, 16 + i * 8)?));
    let ((list, list_len), (data, _)) = (part(1)?, part(4)?);
    // flags, format, offset, size, loop
    let list = read(list as u64, list_len.min(1 << 20) as usize)?;
    let e = list.chunks_exact(24).find(|e| u32_at(e, 12) == Some(size))?;
    let (format, at) = (u32_at(e, 4)?, u32_at(e, 8)?);
    let (kind, ch, rate, align) = (format & 3, format >> 2 & 7, format >> 5 & 0x3ffff, format >> 23 & 0xff);
    if kind != 2 || ch != 2 || rate == 0 {
        return None;
    }
    let mut pcm = adpcm(&read(data as u64 + at as u64, size as usize)?, (align as usize + 22) * 2);
    let rms = (pcm.iter().map(|&v| (v as f64 / 32768.0).powi(2)).sum::<f64>() / pcm.len().max(1) as f64).sqrt();
    let gain = TRACK_RMS / rms.max(1e-6);
    pcm.iter_mut().for_each(|v| *v = (*v as f64 * gain) as i16);
    Some((pcm, rate))
}

/// Microsoft ADPCM, stereo: blocks with a header per channel and 4 bits per sample
fn adpcm(b: &[u8], block: usize) -> Vec<i16> {
    const ADAPT: [i32; 16] = [230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230];
    const COEF: [(i32, i32); 7] = [(256, 0), (512, -256), (0, 0), (192, 64), (240, 0), (460, -208), (392, -232)];
    let mut out = Vec::with_capacity(b.len() * 2);
    for b in b.chunks_exact(block) {
        let word = |i: usize| i16::from_le_bytes([b[i], b[i + 1]]) as i32;
        let coef = [0, 1].map(|c| COEF[(b[c] as usize).min(6)]);
        let mut delta = [word(2), word(4)];
        let mut last = [word(6), word(8)];
        let mut prev = [word(10), word(12)];
        out.extend([prev[0], prev[1], last[0], last[1]].map(|v| v as i16));
        for byte in &b[14..] {
            for (c, n) in [byte >> 4, byte & 15].into_iter().enumerate() {
                let signed = if n > 7 { n as i32 - 16 } else { n as i32 };
                let v = ((last[c] * coef[c].0 + prev[c] * coef[c].1) / 256 + signed * delta[c]).clamp(-32768, 32767);
                (prev[c], last[c]) = (last[c], v);
                delta[c] = (ADAPT[n as usize] * delta[c] >> 8).max(16);
                out.push(v as i16);
            }
        }
    }
    out
}

// ---- files ----

fn wav(pcm: &[i16], ch: u16, rate: u32) -> Vec<u8> {
    let size = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + size as usize);
    w.extend(b"RIFF");
    w.extend((36 + size).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(ch.to_le_bytes());
    w.extend(rate.to_le_bytes());
    w.extend((rate * ch as u32 * 2).to_le_bytes());
    w.extend((ch * 2).to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(size.to_le_bytes());
    w.extend(pcm.iter().flat_map(|v| v.to_le_bytes()));
    w
}

/// A mono sound in the game's format. shell is one of the compiled sounds of res/pixel/game: all of them
/// have the same head, only the rate, the length and the samples after it differ
fn game_sound(shell: &[u8], pcm: &[i16], rate: u32) -> Option<Vec<u8>> {
    // places of these numbers in the head
    const RATE_AT: usize = 1257;
    const COUNT_AT: usize = 1278;
    const BYTES_AT: usize = 1290;
    const SECS_AT: usize = 1303;
    let head = u32_at(shell, 0)? as usize;
    let bytes = shell.len().checked_sub(head)? as u32;
    // a double made of a float: its first three bytes are always 0 and aren't stored one by one
    let secs = |count: usize, rate: u32| ((count as f32 / rate as f32) as f64).to_le_bytes();
    // the numbers are where they are expected: the ones of the shell itself are there
    let there = u32_at(shell, RATE_AT)? == RATE && u32_at(shell, COUNT_AT)? == bytes / 2 && u32_at(shell, BYTES_AT)? == bytes;
    if !there || shell.get(SECS_AT..SECS_AT + 5)? != &secs(bytes as usize / 2, RATE)[3..] {
        return None;
    }
    let mut b = shell[..head].to_vec();
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    put(RATE_AT, &rate.to_le_bytes());
    put(COUNT_AT, &(pcm.len() as u32).to_le_bytes());
    put(BYTES_AT, &(pcm.len() as u32 * 2).to_le_bytes());
    put(SECS_AT, &secs(pcm.len(), rate)[3..]);
    b.extend(pcm.iter().flat_map(|v| v.to_le_bytes()));
    Some(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Our own wavs put into the shell must come out as the game's compiler made them
    #[test]
    fn game_format_matches_the_compiler() {
        let res = super::super::pixel::res_dir();
        let shell = fs::read(res.join("game").join("ak1.vsnd_c")).unwrap();
        for n in ["ak1", "dg1", "step_s", "chit_s", "swing_s", "kill1", "hurt2", "step1"] {
            let w = fs::read(res.join("sounds").join(format!("{n}.wav"))).unwrap();
            let pcm: Vec<i16> = w[44..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
            let rate = u32_at(&w, 24).unwrap();
            assert_eq!(wav(&pcm, 1, rate), w, "{n}.wav");
            let (ours, real) = (game_sound(&shell, &pcm, rate).unwrap(), fs::read(res.join("game").join(format!("{n}.vsnd_c"))).unwrap());
            assert_eq!(ours.len(), real.len(), "{n}");
            // 64..896 is the compiler's note about the source file (24..28 its size), the sound isn't there
            assert!(ours[..24] == real[..24] && ours[28..64] == real[28..64], "{n}: head");
            assert_eq!(ours[896..], real[896..], "{n}");
        }
        assert!(game_sound(&shell[..shell.len() - 2], &[0], RATE).is_none());
    }

    #[test]
    fn effect_is_read() {
        let mut b = b"XNBw\x05\x00\0\0\0\0\x01\x11SoundEffectReader\0\0\0\0\0\x01".to_vec();
        b.extend(18u32.to_le_bytes());
        for v in [1u16, 2] {
            b.extend(v.to_le_bytes());
        }
        b.extend(44_100u32.to_le_bytes());
        b.extend(176_400u32.to_le_bytes());
        for v in [4u16, 16, 0] {
            b.extend(v.to_le_bytes());
        }
        b.extend(8u32.to_le_bytes());
        for v in [16384i16, 0, -16384, -16384] {
            b.extend(v.to_le_bytes());
        }
        assert_eq!(effect(&b).unwrap(), (vec![0.25, -0.5], 44_100));
        b[5] = 0x80;
        assert!(effect(&b).is_none());
        assert!(effect(b"XNBw").is_none());
    }

    #[test]
    fn loudness_and_rate() {
        assert_eq!(finish(&[0.5, -0.25], 0.0, RATE), [16383, -8191]);
        // too loud: turned down as a whole
        assert_eq!(finish(&[0.5, -0.25], 20.0, RATE), [32111, -16055]);
        assert_eq!(finish(&[0.1; 400], 0.0, RATE / 4).len(), 100);
    }

    #[test]
    fn game_folder_is_recognized() {
        let top = std::env::temp_dir().join(format!("fraglight_find_{}", std::process::id()));
        // a copy in a folder with a name in another language, one level deeper than usual
        let game = top.join("\u{418}\u{433}\u{440}\u{44b}").join("Terraria v1.4").join("Terraria");
        let content = game.join("Content");
        fs::create_dir_all(content.join("Sounds")).unwrap();
        // saves of the game: the right name, but no sounds
        fs::create_dir_all(top.join("terraria")).unwrap();
        assert_eq!(content_of(&game), None);
        fs::write(content.join("Wave Bank.xwb"), "").unwrap();
        fs::write(content.join("Sounds").join("Item_11.xnb"), "").unwrap();
        for d in [&game, &content, &game.parent().unwrap().to_path_buf()] {
            assert_eq!(content_of(d).as_ref(), Some(&content), "{}", d.display());
        }
        assert_eq!(content_of(&top), None);
        assert_eq!(content_of(Path::new("")), None);
        assert_eq!(named(&top).iter().filter_map(|d| content_of(d)).collect::<Vec<_>>(), [content]);
        let _ = fs::remove_dir_all(&top);
    }

    /// What each way of looking gives on this PC and how long it takes
    #[test]
    #[ignore]
    fn ways_to_find_the_game() {
        for (name, way) in [("installed", installed as fn() -> Vec<PathBuf>), ("by name", by_name)] {
            let t = std::time::Instant::now();
            let all = way();
            println!("{name}: {:?} of {all:?} in {:?}", all.iter().filter_map(|d| content_of(d)).collect::<Vec<_>>(), t.elapsed());
        }
    }

    // needs Terraria: CLIPFORGE_DATA=<empty folder> cargo test -p clipforge-core terraria -- --ignored
    #[test]
    #[ignore]
    fn reads_the_installed_game() {
        let dir = unpack().expect("Terraria in a Steam library");
        for n in sounds(Path::new("nowhere")).iter().map(|s| s.name) {
            assert!(dir.join(format!("{n}.vsnd_c")).exists() && dir.join(format!("{n}.wav")).exists(), "{n}");
        }
        for (n, _) in TRACKS {
            assert!(dir.join(format!("{n}.wav")).exists(), "{n}");
        }
        let t = std::time::Instant::now();
        assert_eq!(unpack(), ready());
        println!("{} second time {:?}", dir.display(), t.elapsed());
    }
}
