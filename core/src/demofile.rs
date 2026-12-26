// Demo files as they are downloaded: a plain .dem or a packed one (.dem.zst from FACEIT, .dem.gz, .dem.bz2).
// A packed demo is unpacked on the way in, the archive itself is never touched.
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;

use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};

/// For the file dialogs: Windows filters on the last extension only
pub const EXTS: [&str; 4] = ["dem", "zst", "gz", "bz2"];
const MAGIC: &[u8] = b"PBDEMS2\0";

fn ext(path: &str) -> String {
    Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// A demo by its name, packed or not
pub fn is_demo(path: &str) -> bool {
    EXTS.contains(&ext(path).as_str())
}

pub fn is_packed(path: &str) -> bool {
    is_demo(path) && ext(path) != "dem"
}

/// Only one demo is unpacked at a time: the FACEIT import and "Choose .dem" may want the same one
pub(crate) fn lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Path of a plain .dem for any demo file: a .dem stays as it is, a packed one is unpacked first.
/// FACEIT and Valve demos go to csgo\replays, where match history finds them by name. Any other one stays
/// next to its archive: in replays it would be taken for a match of the player.
pub fn open_demo(path: &str, cs2: Option<&str>) -> Result<String, String> {
    if !is_packed(path) {
        return Ok(path.to_string());
    }
    let src = Path::new(path);
    let file = src.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = stem(&file);
    let faceit = crate::faceit::faceit_name(&format!("{stem}.dem")).map(|n| n.0.trim_end_matches(".dem").to_string());
    let known = faceit.or_else(|| crate::valve::valid_name(&stem).then(|| stem.clone()));
    let replays = known.as_ref().and(cs2).and_then(|c| crate::valve::replays_dir(c).ok());
    let dir = replays.unwrap_or_else(|| src.parent().unwrap_or(Path::new("")).to_path_buf());
    unpack_into(src, &dir, known.as_deref().unwrap_or(&stem), known.is_some())
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| t!("couldn't unpack {name}: {e}", name = file, e))
}

/// "x.dem.zst" → "x"; browsers name repeated downloads "x.dem (1).zst" → "x (1)"
fn stem(file: &str) -> String {
    let s = Path::new(file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    match s.to_ascii_lowercase().rfind(".dem") {
        Some(i) if s.len() == i + 4 || s[i + 4..].starts_with(" (") => format!("{}{}", &s[..i], &s[i + 4..]),
        _ => s,
    }
}

/// `unique`: the name belongs to one match, so a whole demo with this name is the right one
fn unpack_into(src: &Path, dir: &Path, stem: &str, unique: bool) -> Result<PathBuf, String> {
    let _one = lock();
    let mut n = 1;
    loop {
        let dst = dir.join(if n == 1 { format!("{stem}.dem") } else { format!("{stem} ({n}).dem") });
        if !dst.exists() {
            return unpack(src, &dst).map(|()| dst);
        }
        if dst.is_file() && ((whole(&dst) && (unique || same_time(src, &dst))) || same(src, &dst)?) {
            return Ok(dst);
        }
        n += 1;
    }
}

fn modified(p: &Path) -> Option<SystemTime> {
    fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// unpack() gives the demo the time of its archive, and repairing the demo keeps it, to the millisecond
fn same_time(a: &Path, b: &Path) -> bool {
    let (Some(a), Some(b)) = (modified(a), modified(b)) else { return false };
    a.duration_since(b).unwrap_or_else(|e| e.duration()).as_millis() < 2
}

/// The header points at the summary in the last bytes of the file, a cut demo ends before it
fn whole(p: &Path) -> bool {
    let mut b = [0u8; 12];
    let Ok(len) = fs::File::open(p).and_then(|mut f| { f.read_exact(&mut b)?; Ok(f.metadata()?.len()) }) else { return false };
    let at = u32::from_le_bytes([b[8], b[9], b[10], b[11]]) as u64;
    b.starts_with(MAGIC) && at > 0 && at < len
}

/// Does the archive hold exactly this file? Different demos part within the first bytes
fn same(src: &Path, dem: &Path) -> Result<bool, String> {
    let mut a = reader(src)?;
    let mut b = BufReader::new(fs::File::open(dem).map_err(|e| e.to_string())?);
    let (mut x, mut y) = (vec![0u8; 1 << 18], vec![0u8; 1 << 18]);
    loop {
        let n = a.read(&mut x).map_err(damaged)?;
        if n == 0 {
            return Ok(b.fill_buf().map_err(|e| e.to_string())?.is_empty());
        }
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// The decoder's own words say nothing more to a player
fn damaged(_: io::Error) -> String {
    t!("the file is damaged or not fully downloaded, download it again").into()
}

fn reader(src: &Path) -> Result<Box<dyn Read>, String> {
    let f = BufReader::with_capacity(1 << 18, fs::File::open(src).map_err(|e| e.to_string())?);
    Ok(match ext(&src.to_string_lossy()).as_str() {
        "zst" => Box::new(Zst { src: f, dec: FrameDecoder::new(), open: false, any: false }),
        "gz" => Box::new(flate2::bufread::MultiGzDecoder::new(f)),
        "bz2" => Box::new(bzip2::bufread::MultiBzDecoder::new(f)),
        _ => Box::new(f),
    })
}

/// Unpacks (or copies a plain .dem) through .part, so a failed run leaves nothing that looks like a demo
pub(crate) fn unpack(src: &Path, dst: &Path) -> Result<(), String> {
    let mut r = reader(src)?;
    let mut buf = Vec::with_capacity(1 << 18);
    r.by_ref().take(MAGIC.len() as u64).read_to_end(&mut buf).map_err(damaged)?;
    if buf != MAGIC {
        return Err(t!("there is no CS2 demo inside").into());
    }
    let tmp = dst.with_extension("dem.part");
    let failed = |e: io::Error| match e.kind() {
        io::ErrorKind::StorageFull => t!("not enough disk space in {dir}", dir = dst.parent().unwrap_or(dst).display()),
        _ => e.to_string(),
    };
    let mut write = || -> Result<(), String> {
        let mut out = fs::File::create(&tmp).map_err(failed)?;
        let mut n = buf.len();
        buf.resize(1 << 18, 0);
        while n > 0 {
            out.write_all(&buf[..n]).map_err(failed)?;
            n = r.read(&mut buf).map_err(damaged)?;
        }
        // the time of the download: match history goes by it
        if let Some(t) = modified(src) {
            let _ = out.set_modified(t);
        }
        drop(out);
        fs::rename(&tmp, dst).map_err(failed)
    };
    write().inspect_err(|_| { let _ = fs::remove_file(&tmp); })
}

/// Zstandard file: ruzstd reads one frame and leaves the rest and the checksum to the caller
struct Zst<R> {
    src: R,
    dec: FrameDecoder,
    open: bool,
    any: bool,
}

impl<R: BufRead> Read for Zst<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if !self.open {
                if self.any && self.src.fill_buf()?.is_empty() {
                    return Ok(0);
                }
                match self.dec.reset(&mut self.src) {
                    Ok(()) => (self.open, self.any) = (true, true),
                    Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame { length, .. })) => {
                        io::copy(&mut self.src.by_ref().take(length.into()), &mut io::sink())?;
                        continue;
                    }
                    Err(e) => return Err(io::Error::other(e)),
                }
            }
            while self.dec.can_collect() < buf.len() && !self.dec.is_finished() {
                self.dec.decode_blocks(&mut self.src, BlockDecodingStrategy::UptoBytes(buf.len())).map_err(io::Error::other)?;
            }
            let n = self.dec.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            if self.dec.get_checksum_from_data().is_some_and(|c| Some(c) != self.dec.get_calculated_checksum()) {
                return Err(io::Error::other("checksum"));
            }
            self.open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fraglight-demofile-{name}"));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// Something with the header of a demo; `n` makes them differ
    fn demo(n: u32) -> Vec<u8> {
        let mut v = MAGIC.to_vec();
        v.extend([0; 8]);
        v.extend((0..150_000u32).flat_map(|i| (i.wrapping_mul(2_654_435_761) ^ n).to_le_bytes()));
        let at = v.len() as u32 - 18;
        v[8..12].copy_from_slice(&at.to_le_bytes());
        v
    }

    fn zst(data: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
    }
    fn gz(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }
    fn bz2(data: &[u8]) -> Vec<u8> {
        let mut e = bzip2::write::BzEncoder::new(vec![], bzip2::Compression::fast());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn put(p: PathBuf, data: &[u8]) -> String {
        fs::write(&p, data).unwrap();
        p.to_string_lossy().into_owned()
    }
    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
    fn age(p: &str, secs: u64) {
        fs::File::options().write(true).open(p).unwrap().set_modified(SystemTime::now() - Duration::from_secs(secs)).unwrap();
    }

    #[test]
    fn file_names() {
        assert!(is_demo("C:/a/x.DEM") && is_demo("x.dem.zst") && is_demo("x.dem (1).ZST") && !is_demo("x.zip") && !is_demo("x.dem.zst.crdownload"));
        assert!(is_packed("x.dem.gz") && !is_packed("x.dem"));
        for (file, want) in [("x.dem.zst", "x"), ("x.DEM (1).gz", "x (1)"), ("x (1).dem.gz", "x (1)"), ("team.demons.zst", "team.demons"), ("x.bz2", "x")] {
            assert_eq!(stem(file), want);
        }
    }

    #[test]
    fn plain_demo_stays() {
        let d = dir("plain");
        let p = put(d.join("a.dem"), &demo(1));
        assert_eq!(open_demo(&p, None).unwrap(), p);
        assert_eq!(names(&d), ["a.dem"]);
    }

    #[test]
    fn unpacks_every_kind() {
        let d = dir("kinds");
        let data = demo(2);
        let pack: [(&str, fn(&[u8]) -> Vec<u8>); 3] = [("zst", zst), ("gz", gz), ("bz2", bz2)];
        for (kind, f) in pack {
            let packed = f(&data);
            let p = put(d.join(format!("{kind}.dem.{kind}")), &packed);
            age(&p, 5000);
            let got = PathBuf::from(open_demo(&p, None).unwrap());
            assert_eq!(got, d.join(format!("{kind}.dem")));
            assert!(fs::read(&got).unwrap() == data && fs::read(&p).unwrap() == packed);
            assert!(same_time(Path::new(&p), &got));
        }
        assert_eq!(names(&d).len(), 6);
    }

    #[test]
    fn zst_of_several_frames() {
        let d = dir("frames");
        let data = demo(3);
        // a frame to skip in between
        let mut packed = zst(&data[..100_000]);
        packed.extend([0x50, 0x2a, 0x4d, 0x18, 3, 0, 0, 0, 1, 2, 3]);
        packed.extend(zst(&data[100_000..]));
        let p = put(d.join("a.dem.zst"), &packed);
        assert!(fs::read(open_demo(&p, None).unwrap()).unwrap() == data);
    }

    #[test]
    fn damaged_archive_leaves_nothing() {
        let d = dir("damaged");
        let data = demo(4);
        for (kind, packed) in [("zst", zst(&data)), ("gz", gz(&data)), ("bz2", bz2(&data))] {
            let name = format!("a.dem.{kind}");
            for cut in [0, 3, packed.len() / 2, packed.len() - 2] {
                let p = put(d.join(&name), &packed[..cut]);
                let e = open_demo(&p, None).unwrap_err();
                assert!(e.contains(&name), "{e}");
                assert_eq!(names(&d), [name.clone()], "{kind} cut at {cut}");
            }
            let mut bad = packed.clone();
            let mid = bad.len() / 2;
            bad[mid] ^= 0x55;
            let p = put(d.join(&name), &bad);
            assert!(open_demo(&p, None).is_err(), "{kind}");
            assert_eq!(names(&d), [name.clone()]);
            fs::remove_file(p).unwrap();
        }
    }

    #[test]
    fn wrong_content() {
        let d = dir("wrong");
        for data in [&b"HL2DEMO\0 a demo of another game"[..], b"abc"] {
            let p = put(d.join("a.dem.gz"), &gz(data));
            let e = open_demo(&p, None).unwrap_err();
            assert!(e.contains(t!("there is no CS2 demo inside")), "{e}");
        }
        assert_eq!(names(&d), ["a.dem.gz"]);
    }

    #[test]
    fn existing_demo() {
        let d = dir("existing");
        let p = put(d.join("a.dem.zst"), &zst(&demo(5)));
        age(&p, 5000);
        // unpacked by hand: the same bytes with another time
        let own = put(d.join("a.dem"), &demo(5));
        assert_eq!(open_demo(&p, None).unwrap(), own);
        // unpacked here and repaired since: other bytes, the time is kept
        fs::write(&own, demo(6)).unwrap();
        age(&own, 5000);
        fs::File::options().write(true).open(&own).unwrap().set_modified(modified(Path::new(&p)).unwrap()).unwrap();
        assert_eq!(open_demo(&p, None).unwrap(), own);
        assert_eq!(names(&d), ["a.dem", "a.dem.zst"]);
        // another demo with this name stays, and so does half of the right one
        for other in [demo(7), demo(5)[..300_000].to_vec()] {
            fs::write(&own, &other).unwrap();
            for _ in 0..2 {
                let got = open_demo(&p, None).unwrap();
                assert_eq!(PathBuf::from(&got), d.join("a (2).dem"));
                assert!(fs::read(&got).unwrap() == demo(5) && fs::read(&own).unwrap() == other);
            }
            assert_eq!(names(&d), ["a (2).dem", "a.dem", "a.dem.zst"]);
        }
        // some programs unpack into a folder with the name of the demo
        fs::create_dir(d.join("b.dem")).unwrap();
        let p = put(d.join("b.dem.zst"), &zst(&demo(8)));
        assert_eq!(PathBuf::from(open_demo(&p, None).unwrap()), d.join("b (2).dem"));
    }

    #[test]
    fn platform_demos_go_to_replays() {
        let d = dir("replays");
        let cs2 = d.join("game/bin/win64/cs2.exe").to_string_lossy().into_owned();
        let replays = d.join("game/csgo/replays");
        let id = "1-0a1b2c3d-1111-2222-3333-444455556666-1-1";
        let p = put(d.join(format!("{id}.dem (1).zst")), &zst(&demo(9)));
        let got = open_demo(&p, Some(&cs2)).unwrap();
        assert_eq!(PathBuf::from(&got), replays.join(format!("{id}.dem")));
        // the match is known by its name, a repaired demo is still the same one
        fs::write(&got, demo(10)).unwrap();
        assert_eq!(open_demo(&p, Some(&cs2)).unwrap(), got);
        let p = put(d.join("match730_0031_0000027015_231.dem.bz2"), &bz2(&demo(11)));
        assert_eq!(PathBuf::from(open_demo(&p, Some(&cs2)).unwrap()), replays.join("match730_0031_0000027015_231.dem"));
        // no game, or a demo of somebody else: next to the archive
        let p = put(d.join("final.dem.gz"), &gz(&demo(12)));
        assert_eq!(PathBuf::from(open_demo(&p, Some(&cs2)).unwrap()), d.join("final.dem"));
        assert_eq!(names(&replays).len(), 2);
    }

    // real demo: CF_ZST=path\x.dem.zst CF_DEMO=the .dem it was made of (--ignored --nocapture), unpacks next to the archive
    #[test]
    #[ignore]
    fn real_demo() {
        let (arc, dem) = (std::env::var("CF_ZST").unwrap(), std::env::var("CF_DEMO").unwrap());
        let run = |what: &str| {
            let t = std::time::Instant::now();
            let got = open_demo(&arc, None).unwrap();
            println!("{what}: {:.2} s", t.elapsed().as_secs_f64());
            got
        };
        let got = run("unpacked");
        assert!(whole(Path::new(&got)) && fs::read(&dem).unwrap() == fs::read(&got).unwrap());
        assert_eq!(run("already there"), got);
        age(&got, 0);
        assert_eq!(run("compared"), got);
    }
}
