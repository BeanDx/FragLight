// "Pixel world": pixel-art weapons, a retro HUD and matching sounds inside CS2 for one recording.
// The game files stay untouched: pixelhook.dll (source in pixelhook/) sits in the game process and swaps
// the bytes of the listed pak entries while the game reads them. Everything that depends on the CS2 build
// (where an entry lies in the paks, how big it is, the current HUD styles and scripts) is worked out here
// from the player's own game before every launch, so a CS2 update doesn't break the mode. An entry the
// update removed or shrank just stays as in the game.
// Everything the mode needs is in res/pixel (see its README).
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static PIXEL_DIR: OnceLock<PathBuf> = OnceLock::new();

/// pixel folder next to the installed exe; without it, res/pixel from source
pub fn set_pixel_dir(dir: PathBuf) {
    let _ = PIXEL_DIR.set(dir);
}

pub fn res_dir() -> PathBuf {
    PIXEL_DIR.get().filter(|d| d.exists()).cloned().unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../res/pixel"))
}

/// Which parts of the mode are on
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Parts {
    pub weapons: bool,
    pub hud: bool,
    pub sounds: bool,
    /// other models for the players (actors.rs). Not a part of the mode, but they get into the game the same way
    pub actors: bool,
}

impl Parts {
    pub fn any(self) -> bool {
        self.weapons || self.hud || self.sounds || self.actors
    }
}

/// The mode's sounds are quiet in the game's own mix: how much louder the recording gets, dB
pub const GAME_GAIN: f32 = 8.0;
/// Track volume next to the game
pub const MUSIC_VOL: f32 = 0.10;

/// The player's Terraria has the real track, otherwise it's our own one
pub fn music_file(track: u32) -> PathBuf {
    let name = format!("music_{}.wav", track.clamp(1, 2));
    super::terraria::ready().map(|d| d.join(&name)).filter(|f| f.exists()).unwrap_or_else(|| res_dir().join("sounds").join(name))
}

/// Game settings the HUD is drawn for: the frame sits around the radar of exactly this size
pub const HUD_CMDS: &str = "cl_drawhud 1\ncl_draw_only_deathnotices 0\ncl_spec_show_bindings 0\ncl_teamcounter_playercount_instead_of_avatars 1\n\
cl_hud_color 1\ncl_hud_radar_scale 1.15\nhud_scaling 1\nsafezonex 0.96\nsafezoney 0.94\ncl_radar_square_always 0\ncl_radar_square_when_spectating 0\n\
cl_hud_telemetry_frametime_show 0\ncl_hud_telemetry_ping_show 0\ncl_hud_telemetry_net_misdelivery_show 0\ncl_trueview_show_status 0\ncl_showfps 0\n";

// ---- the game's pak index ----

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Entry {
    crc: u32,
    arch: u16,
    off: u32,
    len: u32,
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// pak01_dir.vpk (version 2): path → where it lies. Entries with bytes kept in the index itself are skipped
fn read_index(d: &[u8]) -> Option<HashMap<String, Entry>> {
    if u32_at(d, 0)? != 0x55AA_1234 || u32_at(d, 4)? != 2 {
        return None;
    }
    let mut pos = 28;
    let text = |pos: &mut usize| -> Option<String> {
        let n = d.get(*pos..)?.iter().position(|&c| c == 0)?;
        let s = String::from_utf8_lossy(&d[*pos..*pos + n]).into_owned();
        *pos += n + 1;
        Some(s)
    };
    let mut out = HashMap::new();
    loop {
        let ext = text(&mut pos)?;
        if ext.is_empty() {
            return Some(out);
        }
        loop {
            let dir = text(&mut pos)?;
            if dir.is_empty() {
                break;
            }
            loop {
                let name = text(&mut pos)?;
                if name.is_empty() {
                    break;
                }
                let e = Entry { crc: u32_at(d, pos)?, arch: u16_at(d, pos + 6)?, off: u32_at(d, pos + 8)?, len: u32_at(d, pos + 12)? };
                let pre = u16_at(d, pos + 4)? as usize;
                pos += 18 + pre;
                if pre == 0 && e.arch != 0x7fff {
                    out.insert(format!("{dir}/{name}.{ext}"), e);
                }
            }
        }
    }
}

pub(super) struct Pak {
    csgo: PathBuf,
    index: HashMap<String, Entry>,
}

impl Pak {
    pub(super) fn open(csgo: &Path) -> Result<Pak, String> {
        let dir = fs::read(csgo.join("pak01_dir.vpk")).map_err(|_| t!("pak01_dir.vpk not found in the CS2 folder").to_string())?;
        let index = read_index(&dir).ok_or(t!("couldn't read the CS2 file list"))?;
        Ok(Pak { csgo: csgo.to_path_buf(), index })
    }

    pub(super) fn entry(&self, path: &str) -> Option<&Entry> {
        self.index.get(path)
    }

    fn read(&self, path: &str) -> Option<(Entry, Vec<u8>)> {
        let e = *self.index.get(path)?;
        let mut f = fs::File::open(self.csgo.join(format!("pak01_{:03}.vpk", e.arch))).ok()?;
        f.seek(SeekFrom::Start(e.off as u64)).ok()?;
        let mut b = vec![0; e.len as usize];
        f.read_exact(&mut b).ok()?;
        Some((e, b))
    }
}

/// A line of pixel.cfg: this entry becomes that file. crc 0: the file already has the entry's checksum
fn cfg_line(e: &Entry, crc: u32, file: &Path) -> String {
    format!("pak01_{:03}.vpk {} {} {crc} {}\n", e.arch, e.off, e.len, file.display())
}

// ---- text resources of the HUD (svg, css, js) ----

/// Where the text of a compiled resource starts and ends
fn text_range(path: &str, b: &[u8]) -> Option<(usize, usize)> {
    let mut p = 8 + u32_at(b, 8)? as usize;
    for _ in 0..u32_at(b, 12)? {
        if b.get(p..p + 4)? == b"DATA" {
            let start = p + 4 + u32_at(b, p + 4)? as usize;
            let end = start + u32_at(b, p + 8)? as usize;
            let mut h = 0;
            if !path.ends_with(".vts_c") {
                h = 6;
            }
            if path.ends_with(".vcss_c") {
                for _ in 0..u16_at(b, start + 4)? {
                    h += b.get(start + h..)?.iter().position(|&c| c == 0)? + 1 + 8;
                }
            }
            return (start + h <= end && end <= b.len()).then_some((start + h, end));
        }
        p += 12;
    }
    None
}

const FIX: usize = 8;

fn crc32(b: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(b);
    c.sum()
}

/// Puts new text into a resource without changing its size or checksum: the leftover room is a comment
/// (open … close) whose last 8 characters are picked so that the CRC32 comes out the same.
/// The last 4 bytes of the entry are left as they were. None: the text doesn't fit
fn pack(path: &str, orig: &[u8], text: impl Fn(&str) -> Option<(String, String)>, open: &str, close: &str) -> Option<Vec<u8>> {
    let (a, z) = text_range(path, orig)?;
    let used = a + orig[a..z].iter().rposition(|&c| c != 0)? + 1;
    let (head, tail) = text(std::str::from_utf8(&orig[a..used]).ok()?)?;
    let fixed = head.len() + open.len() + FIX + close.len() + tail.len() + (z - used);
    let room = (z - a).checked_sub(fixed)?;
    let mut b = orig[..a].to_vec();
    b.extend_from_slice(head.as_bytes());
    b.extend_from_slice(open.as_bytes());
    b.resize(b.len() + room, b' ');
    let at = b.len();
    b.extend_from_slice(&[b'@'; FIX]);
    b.extend_from_slice(close.as_bytes());
    b.extend_from_slice(tail.as_bytes());
    b.extend_from_slice(&orig[used..]);
    if b.len() != orig.len() || b[b.len() - 4..] != orig[orig.len() - 4..] {
        return None;
    }
    // CRC32 is linear: every flipped bit changes it by its own constant, solve for the set of flips
    let c0 = crc32(&b);
    let mut basis: Vec<(u32, u64)> = Vec::new();
    for k in 0..FIX {
        for bit in 0..5 {
            b[at + k] ^= 1 << bit;
            let mut v = crc32(&b) ^ c0;
            b[at + k] ^= 1 << bit;
            let mut m = 1u64 << (k * 5 + bit);
            for &(bv, bm) in &basis {
                if v ^ bv < v {
                    v ^= bv;
                    m ^= bm;
                }
            }
            if v != 0 {
                basis.push((v, m));
                basis.sort_by(|x, y| y.0.cmp(&x.0));
            }
        }
    }
    let (mut w, mut flips) = (crc32(orig) ^ c0, 0u64);
    for &(bv, bm) in &basis {
        if w ^ bv < w {
            w ^= bv;
            flips ^= bm;
        }
    }
    for i in 0..FIX * 5 {
        if flips >> i & 1 == 1 {
            b[at + i / 5] ^= 1 << (i % 5);
        }
    }
    (w == 0 && crc32(&b) == crc32(orig)).then_some(b)
}

/// Frees room in a stylesheet: drops single-selector rules that a demo recording never uses.
/// Not the ones that keep something hidden: without its rule it would show up
fn drop_rules(css: &str, words: &[&str]) -> String {
    let (mut out, mut depth, mut start, mut open) = (String::with_capacity(css.len()), 0usize, 0, 0);
    for (i, c) in css.char_indices() {
        match c {
            '{' => {
                if depth == 0 {
                    open = i;
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    let sel = &css[start..open];
                    let body = &css[open + 1..i];
                    let plain = !body.contains('{') && !body.contains("collapse") && !sel.contains(['@', ',', ';', '/']);
                    if !(plain && words.iter().any(|w| sel.contains(w))) {
                        out.push_str(&css[start..=i]);
                    }
                    start = i + 1;
                }
            }
            _ => {}
        }
    }
    out.push_str(&css[start..]);
    out
}

const UNUSED: [&str; 6] = [
    ".Language_vietnamese", ".survival", ".coopmission", ".weapon-selection--armsrace", ".DeathNoticeWipe", ".HudSpecAdr",
];

/// "img-shadow: color-rarity-3 rarity-glow" → no shadow: the glow smears the pixel icons
fn no_glow(css: &str) -> String {
    const HEAD: &str = "img-shadow: color-rarity-";
    const TAIL: &str = " rarity-glow";
    let (mut out, mut rest) = (String::with_capacity(css.len()), css);
    while let Some(i) = rest.find(HEAD) {
        let after = &rest[i + HEAD.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        out.push_str(&rest[..i]);
        if digits > 0 && after[digits..].starts_with(TAIL) {
            out.push_str("img-shadow:none");
            rest = &after[digits + TAIL.len()..];
        } else {
            out.push_str(HEAD);
            rest = after;
        }
    }
    out + rest
}

const RIFLES: &str = "ak47 aug awp bizon famas g3sg1 galilar m249 m4a1 m4a1_silencer m4a1_silencer_off mac10 mag7 mp5sd mp7 mp9 negev nova p90 sawedoff scar20 sg556 ssg08 ump45 xm1014";
const PISTOLS: &str = "deagle cz75a elite fiveseven glock hkp2000 p2000 p250 revolver taser tec9 usp_silencer usp_silencer_off";
const ICONS: &str = "panorama/images/icons/equipment/";
/// HUD pictures live in place of team logos, which a demo of a normal match never shows
const LOGOS: &str = "panorama/images/tournaments/teams/";
/// file in res/pixel/hud, its mark in hud.js, the logo it takes
const ART: [(&str, &str, &str); 8] = [
    ("frame", "@FRAME@", "myxmg"), ("heart", "@H1@", "cm"), ("heart_empty", "@H0@", "qb"), ("buff0", "@B0@", "mss"),
    ("buff1", "@B1@", "ebet"), ("buff2", "@B2@", "ad"), ("buff3", "@B3@", "nf"), ("buff4", "@B4@", "dat"),
];
const SCRIPT: &str = "panorama/scripts/particle_controls.vts_c";
const FONT: &str = "font-family:'Comic Sans MS','Arial Unicode MS';";

pub(super) struct Out<'a> {
    pub(super) pak: &'a Pak,
    dir: PathBuf,
    cfg: String,
    skipped: Vec<String>,
}

impl Out<'_> {
    /// The whole entry becomes this file, if there's room for it
    pub(super) fn swap(&mut self, path: &str, file: &Path) {
        match self.pak.index.get(path) {
            Some(e) if fits(e, file) => self.cfg += &cfg_line(e, e.crc, file),
            _ => self.skipped.push(path.to_string()),
        }
    }

    fn put(&mut self, path: &str, text: impl Fn(&str) -> Option<(String, String)>, open: &str, close: &str) -> Result<bool, String> {
        let packed = self.pak.read(path).and_then(|(e, orig)| pack(path, &orig, text, open, close).map(|b| (e, b)));
        let Some((e, b)) = packed else {
            self.skipped.push(path.to_string());
            return Ok(false);
        };
        let file = self.dir.join(format!("{}.bin", path.rsplit('/').next().unwrap_or(path)));
        fs::write(&file, &b[..b.len() - 4]).map_err(|e| format!("{}: {e}", file.display()))?;
        self.cfg += &cfg_line(&e, 0, &file);
        Ok(true)
    }

    fn svg(&mut self, path: &str, art: &str) -> Result<bool, String> {
        let body = art.trim_end().strip_suffix("</svg>").unwrap_or(art).to_string();
        // the file's own line end stays: its last bytes must not change
        self.put(path, |old| Some((body.clone(), format!("</svg>{}", &old[old.trim_end().len()..]))), "<!--", "-->")
    }

    fn css(&mut self, name: &str, add: &str, edit: fn(&str) -> String) -> Result<bool, String> {
        self.put(&format!("panorama/styles/hud/{name}.vcss_c"), |old| Some((edit(&drop_rules(old, &UNUSED)) + add, String::new())), "/*", "*/")
    }
}

fn hud(out: &mut Out, res: &Path, parts: Parts) -> Result<(), String> {
    let art = |n: &str| fs::read_to_string(res.join("hud").join(format!("{n}.svg"))).map_err(|e| format!("{n}.svg: {e}"));
    let mut js = fs::read_to_string(res.join("hud").join("hud.js")).map_err(|e| format!("hud.js: {e}"))?;
    if parts.hud {
        // a logo gone after an update or too small for the picture: any other one that fits
        let mut spare: Vec<String> = out.pak.index.iter().filter(|(p, _)| p.starts_with(LOGOS) && p.ends_with(".vsvg_c")).map(|(p, _)| p.clone()).collect();
        spare.sort_by_key(|p| (std::cmp::Reverse(out.pak.index[p].len), p.clone()));
        let mut taken: HashSet<String> = ART.iter().map(|a| format!("{LOGOS}{}.vsvg_c", a.2)).collect();
        for (file, mark, logo) in ART {
            let pic = art(file)?;
            let mut host = format!("{LOGOS}{logo}.vsvg_c");
            while !out.svg(&host, &pic)? {
                let Some(next) = spare.iter().find(|p| !taken.contains(*p)).cloned() else {
                    return Err(t!("CS2 changed and the pixel HUD doesn't fit it, turn the HUD off in Pixel world").into());
                };
                taken.insert(next.clone());
                host = next;
            }
            js = js.replace(mark, host.trim_start_matches(LOGOS).trim_end_matches(".vsvg_c"));
        }
        for (names, file) in [(RIFLES, "rifle"), (PISTOLS, "pistol")] {
            let pic = art(file)?;
            for n in names.split(' ') {
                out.svg(&format!("{ICONS}{n}.vsvg_c"), &pic)?;
            }
        }
        let sword = art("sword")?;
        let mut knives: Vec<String> = out.pak.index.keys().filter(|p| p.starts_with(ICONS) && p.ends_with(".vsvg_c") && (p.contains("knife") || p.contains("bayonet"))).cloned().collect();
        knives.sort();
        for k in knives {
            out.svg(&k, &sword)?;
        }
        out.css("hudweaponselection", ".weapon-selection .weapon-selection-item{-s2-mix-blend-mode:normal;}.weapon-selection .weapon-selection-item .weapon-selection-item-icon-main{opacity:1;}",
            |o| no_glow(&o.replace("hud-colorize-wash--hsv", "pxoff")))?;
        out.css("huddeathnotice", &format!(".DeathNotice .DeathNoticeContent Label{{{FONT}font-weight:bold;font-size:17px;letter-spacing:0px;}}.DeathNotice .DeathNoticeIcon{{saturation:0;brightness:14;}}.DeathNotice_Killer .DeathNoticeBG{{background-color:#0b0a0cf2;}}"),
            str::to_string)?;
        out.css("hudhealthammocenter", ".HudHealthAmmoCenter .HudSpecplayer__Bg,.hud-HA-center .HudSpecplayer__Avatar{visibility:collapse;}.hud-HA .hud-HA-center__circle{opacity:1;visibility:visible;}",
            str::to_string)?;
    }
    // the script draws the HUD and plays the hurt and kill sounds, so it's needed for either
    let js = js.replace("@HUD@", &parts.hud.to_string()).replace("@SND@", &parts.sounds.to_string());
    let ok = out.put(SCRIPT, |old| Some((old[..old.find("//# source").unwrap_or(old.len())].to_string() + &js, String::new())), "/*", "*/")?;
    if !ok && parts.hud {
        return Err(t!("CS2 changed and the pixel HUD doesn't fit it, turn the HUD off in Pixel world").into());
    }
    Ok(())
}

// ---- models and sounds ----

#[derive(Deserialize)]
struct Set {
    models: BTreeMap<String, String>,
    /// our sound → game sounds it replaces
    sounds: BTreeMap<String, Vec<String>>,
    events: BTreeMap<String, Event>,
}
#[derive(Deserialize)]
struct Event {
    file: String,
    /// checksum of the game's file this one was made from
    crc: u32,
}

/// The hook needs 4 spare bytes at the end of an entry for the checksum
pub(super) fn fits(e: &Entry, file: &Path) -> bool {
    fs::metadata(file).is_ok_and(|m| m.len() + 4 <= e.len as u64)
}

/// real: folder with sounds of the player's Terraria (terraria.rs), ours are used without it
fn models_and_sounds(out: &mut Out, res: &Path, parts: Parts, real: Option<&Path>) -> Result<(), String> {
    let set: Set = fs::read(res.join("set.json")).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())).map_err(|e| format!("set.json: {e}"))?;
    if parts.weapons {
        for (path, file) in &set.models {
            out.swap(path, &res.join("models").join(file));
        }
    }
    if parts.sounds {
        let game = res.join("game");
        for (ours, paths) in &set.sounds {
            // a short version for game files smaller than our sound: step1 → step_s
            let names = [ours.clone(), format!("{}_s", ours.trim_end_matches(|c: char| c.is_ascii_digit()))];
            let files: Vec<PathBuf> = real.into_iter().chain([game.as_path()]).flat_map(|d| names.iter().map(move |n| d.join(format!("{n}.vsnd_c")))).collect();
            for p in paths {
                let path = format!("{p}.vsnd_c");
                match out.pak.index.get(&path).and_then(|e| files.iter().find(|f| fits(e, f)).map(|f| (e, f))) {
                    Some((e, f)) => out.cfg += &cfg_line(e, e.crc, f),
                    None => out.skipped.push(path),
                }
            }
        }
        // volume rules (own shots loud, everybody else's quiet) are the game's file with our numbers:
        // after an update that touched it, the game's own rules are safer than old ones
        for (path, ev) in &set.events {
            let f = game.join(&ev.file);
            match out.pak.index.get(path) {
                Some(e) if e.crc == ev.crc && fits(e, &f) => out.cfg += &cfg_line(e, e.crc, &f),
                _ => out.skipped.push(path.clone()),
            }
        }
    }
    Ok(())
}

fn fonts(csgo: &Path, dir: &Path) -> Result<(), String> {
    // Panorama only takes the system fonts from this list; add the one the HUD is written in
    let Ok(list) = fs::read_to_string(csgo.join("panorama").join("fonts").join("fonts.conf")) else { return Ok(()) };
    let cache = dir.join("fontcache");
    let _ = fs::create_dir_all(&cache);
    let list = list
        .replacen("<fontpattern>Arial</fontpattern>", "<fontpattern>Arial</fontpattern><fontpattern>comic</fontpattern>", 1)
        .replace("<cachedir>WINDOWSTEMPDIR_FONTCONFIG_CACHE</cachedir>", &format!("<cachedir>{}</cachedir>", cache.to_string_lossy().replace('\\', "/")))
        .replace("<cachedir>~/.fontconfig</cachedir>", "");
    fs::write(dir.join("fonts.conf"), list).map_err(|e| e.to_string())
}

/// Where everything made for a recording goes. Not "pixel": the app is installed right into the data folder,
/// so that one holds its own files (res_dir) and is replaced by every update
pub(super) fn own_dir() -> PathBuf {
    crate::util::data_dir().join("pixel-world")
}

pub(super) fn csgo_dir(cs2: &str) -> Result<PathBuf, String> {
    Ok(Path::new(cs2).ancestors().nth(3).ok_or(t!("invalid cs2.exe path"))?.join("csgo"))
}

/// Textures of our models: they aren't in the game's paks, so they lie next to them as files
pub(super) fn copy_materials(from: &Path, csgo: &Path) -> Result<(), String> {
    let mats = csgo.join("materials").join("clipforge");
    fs::create_dir_all(&mats).map_err(|e| e.to_string())?;
    for e in fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
        fs::copy(e.path(), mats.join(e.file_name())).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Gets everything ready for a launch and returns the hook's path (for -hookDllPath)
pub fn prepare(cs2: &str, parts: Parts) -> Result<PathBuf, String> {
    let csgo = csgo_dir(cs2)?;
    let res = fs::canonicalize(res_dir()).map_err(|_| t!("the app is missing the Pixel world files (pixel folder)").to_string())?;
    // canonicalize gives \\?\C:\…, the game side wants a plain path
    let res = PathBuf::from(res.to_string_lossy().trim_start_matches(r"\\?\"));
    let dir = own_dir();
    let hook = dir.join("pixelhook.dll");
    let _ = fs::remove_dir_all(dir.join("hud"));
    fs::create_dir_all(dir.join("hud")).map_err(|e| e.to_string())?;
    fs::copy(res.join("pixelhook.dll"), &hook).map_err(|e| format!("pixelhook.dll: {e}"))?;
    let pak = Pak::open(&csgo)?;
    let mut out = Out { pak: &pak, dir: dir.join("hud"), cfg: String::new(), skipped: Vec::new() };
    let real = if parts.sounds { super::terraria::unpack() } else { None };
    log::info!("pixel world: sounds from {}", real.as_deref().unwrap_or(&res).display());
    models_and_sounds(&mut out, &res, parts, real.as_deref())?;
    if parts.weapons {
        copy_materials(&res.join("materials"), &csgo)?;
    }
    if parts.actors {
        super::actors::put(&mut out, &res, &csgo)?;
    }
    let _ = fs::remove_file(dir.join("fonts.conf"));
    if parts.hud || parts.sounds {
        hud(&mut out, &res, parts)?;
    }
    if parts.hud {
        fonts(&csgo, &dir)?;
        keep_convars();
    }
    if !out.skipped.is_empty() {
        log::warn!("pixel world: {} game files left as is: {:?}", out.skipped.len(), &out.skipped[..out.skipped.len().min(12)]);
    }
    fs::write(dir.join("pixel.cfg"), &out.cfg).map_err(|e| e.to_string())?;
    Ok(hook)
}

// ---- the player's own settings ----
// The HUD needs its own radar size and screen edges, and CS2 saves those as the player's settings.
// So the settings files are kept aside for the recording and come back when the game is closed.

fn cfg_dirs() -> Vec<PathBuf> {
    let root = Path::new(&crate::steam::steam_root()).join("userdata");
    fs::read_dir(root).map(|rd| rd.flatten().map(|e| e.path().join("730").join("local").join("cfg")).filter(|d| d.is_dir()).collect()).unwrap_or_default()
}

/// How the game places its HUD, from the settings of the account that played last
pub fn hud_box() -> crate::hud::HudBox {
    let last = cfg_dirs().into_iter().map(|d| d.join("cs2_machine_convars.vcfg")).filter_map(|p| Some((fs::metadata(&p).ok()?.modified().ok()?, p))).max();
    last.and_then(|(_, p)| fs::read_to_string(p).ok()).map(|s| crate::hud::HudBox::read(&s)).unwrap_or_default()
}

const KEEP: &str = "fraglight";

fn keep_in(dir: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.contains("convars") && name.ends_with(".vcfg") {
            let bak = p.with_extension(format!("vcfg.{KEEP}"));
            // a copy left by a crashed run is the real one, don't overwrite it
            if !bak.exists() {
                let _ = fs::copy(&p, bak);
            }
        }
    }
}

fn restore_in(dir: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == KEEP) {
            let _ = fs::rename(&p, p.with_extension(""));
        }
    }
}

fn keep_convars() {
    cfg_dirs().iter().for_each(|d| keep_in(d));
}

pub fn restore_convars() {
    cfg_dirs().iter().for_each(|d| restore_in(d));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a compiled resource with one DATA block of the given text
    fn resource(text: &str, tail: usize) -> Vec<u8> {
        let mut b = vec![0u8; 8];
        b.extend(8u32.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend(b"DATA");
        b.extend(8u32.to_le_bytes());
        b.extend(((6 + text.len() + tail) as u32).to_le_bytes());
        b.extend([1, 2, 3, 4, 0, 0]);
        b.extend(text.as_bytes());
        b.resize(b.len() + tail, 0);
        b
    }

    #[test]
    fn packed_resource_keeps_size_and_checksum() {
        let orig = resource(&"<svg>".repeat(40), 6);
        let b = pack("a.vsvg_c", &orig, |_| Some(("<svg><path/>".into(), "</svg>".into())), "<!--", "-->").unwrap();
        assert_eq!((b.len(), crc32(&b)), (orig.len(), crc32(&orig)));
        let (a, z) = text_range("a.vsvg_c", &b).unwrap();
        let t = std::str::from_utf8(&b[a..z]).unwrap().trim_end_matches('\0');
        assert!(t.starts_with("<svg><path/><!--") && t.ends_with("--></svg>"));
        // too long: nothing instead of a broken file
        assert!(pack("a.vsvg_c", &orig, |_| Some(("x".repeat(400), String::new())), "<!--", "-->").is_none());
    }

    #[test]
    fn stylesheet_edits() {
        let css = "@define a:1;.a{b:c}.x.survival{q:w}.x.survival,.b{q:w}@keyframes k{from{a:b}to{a:c}}.coopmission .z{a:b}.DeathNoticeWipeBox{visibility: collapse;}";
        assert_eq!(drop_rules(css, &UNUSED), "@define a:1;.a{b:c}.x.survival,.b{q:w}@keyframes k{from{a:b}to{a:c}}.DeathNoticeWipeBox{visibility: collapse;}");
        assert_eq!(no_glow(".a{img-shadow: color-rarity-12 rarity-glow;}.b{img-shadow: color-rarity-x}"), ".a{img-shadow:none;}.b{img-shadow: color-rarity-x}");
    }

    #[test]
    fn index_is_read() {
        let mut d = 0x55AA_1234u32.to_le_bytes().to_vec();
        d.extend(2u32.to_le_bytes());
        d.resize(28, 0);
        let entry = |crc: u32, pre: u16, arch: u16| {
            let mut e = crc.to_le_bytes().to_vec();
            e.extend(pre.to_le_bytes());
            e.extend(arch.to_le_bytes());
            e.extend(100u32.to_le_bytes());
            e.extend(200u32.to_le_bytes());
            e.extend(0xffffu16.to_le_bytes());
            e.resize(e.len() + pre as usize, 7);
            e
        };
        d.extend(b"vsnd_c\0sounds/ui\0a\0");
        d.extend(entry(5, 0, 3));
        d.extend(b"b\0");
        d.extend(entry(6, 4, 3));
        d.extend(b"\0\0\0");
        let i = read_index(&d).unwrap();
        assert_eq!(i.len(), 1);
        assert_eq!(i["sounds/ui/a.vsnd_c"], Entry { crc: 5, arch: 3, off: 100, len: 200 });
    }

    #[test]
    fn settings_come_back() {
        let d = std::env::temp_dir().join(format!("fraglight_pixel_{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("cs2_user_convars_0_slot0.vcfg"), "mine").unwrap();
        keep_in(&d);
        fs::write(d.join("cs2_user_convars_0_slot0.vcfg"), "changed").unwrap();
        keep_in(&d);
        restore_in(&d);
        assert_eq!(fs::read_to_string(d.join("cs2_user_convars_0_slot0.vcfg")).unwrap(), "mine");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn own_files_stay_out_of_the_installed_ones() {
        // folders the installer puts next to the exe, which is the data folder
        for installed in ["parser", "sky", "pixel", "pov", "ue"] {
            assert!(!own_dir().starts_with(crate::util::data_dir().join(installed)), "{installed}");
        }
    }

    // The app as it's installed: its files are inside the data folder. Needs CS2, not running:
    // CS2_EXE=<cs2.exe> CLIPFORGE_DATA=<empty folder> cargo test -p clipforge-core installed_layout -- --ignored
    #[test]
    #[ignore]
    fn prepares_in_the_installed_layout() {
        let data = PathBuf::from(std::env::var_os("CLIPFORGE_DATA").unwrap());
        fn list(d: &Path) -> Vec<(PathBuf, u64)> {
            let mut v: Vec<_> = fs::read_dir(d).unwrap().flatten().flat_map(|e| if e.path().is_dir() { list(&e.path()) } else { vec![(e.path(), e.metadata().unwrap().len())] }).collect();
            v.sort();
            v
        }
        fn copy(a: &Path, b: &Path) {
            fs::create_dir_all(b).unwrap();
            for e in fs::read_dir(a).unwrap().flatten() {
                let to = b.join(e.file_name());
                if e.path().is_dir() { copy(&e.path(), &to) } else { fs::copy(e.path(), to).map(|_| ()).unwrap() }
            }
        }
        copy(&res_dir(), &data.join("pixel"));
        set_pixel_dir(data.join("pixel"));
        let before = list(&data.join("pixel"));
        for _ in 0..2 {
            let hook = prepare(&std::env::var("CS2_EXE").unwrap(), Parts { weapons: true, hud: true, sounds: true, actors: true });
            restore_convars();
            let hook = hook.unwrap();
            assert!(hook.exists());
            let cfg = fs::read_to_string(hook.with_file_name("pixel.cfg")).unwrap();
            println!("{} lines in {}", cfg.lines().count(), hook.display());
            assert!(cfg.lines().count() > 500);
        }
        assert_eq!(before, list(&data.join("pixel")));
    }

    // needs CS2: CS2_EXE=<cs2.exe> CLIPFORGE_DATA=<empty folder> cargo test -p clipforge-core pixel -- --ignored
    #[test]
    #[ignore]
    fn builds_from_the_installed_game() {
        let cs2 = std::env::var("CS2_EXE").unwrap();
        let csgo = Path::new(&cs2).ancestors().nth(3).unwrap().join("csgo");
        let res = res_dir();
        let dir = std::env::temp_dir().join("fraglight_pixel_game");
        fs::create_dir_all(&dir).unwrap();
        let pak = Pak::open(&csgo).unwrap();
        let parts = Parts { weapons: true, hud: true, sounds: true, actors: false };
        let mut out = Out { pak: &pak, dir: dir.clone(), cfg: String::new(), skipped: Vec::new() };
        let real = crate::rec::terraria::unpack();
        models_and_sounds(&mut out, &res, parts, real.as_deref()).unwrap();
        println!("sounds from {real:?}, {} of its files used", real.as_ref().map_or(0, |d| out.cfg.matches(&*d.to_string_lossy()).count()));
        let r = hud(&mut out, &res, parts);
        println!("{} replaced, skipped {:?} {r:?}", out.cfg.lines().count(), out.skipped);
        fs::write(dir.join("pixel.cfg"), &out.cfg).unwrap();
        assert!(out.skipped.is_empty());
    }
}
