// What the CS:GO half needs in the game folder: Metamod, SourceMod and our replay plugin.
// Only missing files are added. A manifest in the game folder lists them, so remove() takes out exactly those.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One official package: the build is fixed, the hash is checked before anything is unpacked
struct Package {
    stage: &'static str,
    url: &'static str,
    sha256: &'static str,
    /// the package counts as installed when this file is there; it is copied last
    mark: &'static str,
}

const PACKAGES: [Package; 2] = [
    Package {
        stage: "metamod",
        url: "https://mms.alliedmods.net/mmsdrop/1.12/mmsource-1.12.0-git1231-windows.zip",
        sha256: "9ea0df1022e49af680a0abfd037f91ffc331f6bda113e161d2c460e3a76fce32",
        mark: "addons/metamod/bin/server.dll",
    },
    Package {
        stage: "sourcemod",
        url: "https://sm.alliedmods.net/smdrop/1.12/sourcemod-1.12.0-git7265-windows.zip",
        sha256: "63dbf5da2557c10b3986791fd29e5b95e9282777837769ef29378bb0e1fc7784",
        mark: "addons/sourcemod/bin/sourcemod_mm.dll",
    },
];

/// Files of csgo/ in our folder and where the game wants them
const PLUGIN: [(&str, &str); 2] = [
    ("fragreplay.smx", "addons/sourcemod/plugins/fragreplay.smx"),
    ("paintkits.txt", "addons/sourcemod/data/fragreplay/paintkits.txt"),
];

const CORE: &str = "addons/sourcemod/configs/core.cfg";
/// SourceMod refuses to set weapon skins while it follows Valve's rules for public servers (ours is local and
/// offline), and its updater would change files behind our back
const VALUES: [(&str, &str); 2] = [("FollowCSGOServerGuidelines", "no"), ("DisableAutoUpdate", "yes")];
const MANIFEST: &str = "addons/fraglight.json";
const BACKUP: &str = "before_fraglight";

/// Folder with csgo.exe: the given one or the one from Steam
pub fn find(hint: &str) -> Option<PathBuf> {
    let ok = |p: &Path| p.join("csgo.exe").exists() && p.join("csgo").is_dir();
    if !hint.is_empty() {
        return Some(PathBuf::from(hint)).filter(|p| ok(p));
    }
    ["steamapps/common/csgo legacy", "steamapps/common/Counter-Strike Global Offensive"].iter().filter_map(|d| crate::steam::find_file(&format!("{d}/csgo.exe"))).find_map(|e| e.parent().map(Path::to_path_buf)).filter(|p| ok(p))
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub csgo: Option<PathBuf>,
    pub metamod: bool,
    pub sourcemod: bool,
    /// our plugin, same version as in the app
    pub plugin: bool,
}

impl Status {
    pub fn ready(&self) -> bool {
        self.csgo.is_some() && self.metamod && self.sourcemod && self.plugin
    }
}

/// What run() added, paths from the csgo folder
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Manifest {
    files: BTreeSet<String>,
    dirs: BTreeSet<String>,
    /// hashes of the added settings files: one that was edited later stays when everything else goes
    configs: BTreeMap<String, String>,
    /// values of an existing core.cfg before ours
    values: BTreeMap<String, String>,
}

impl Manifest {
    fn load(game: &Path) -> Option<Manifest> {
        serde_json::from_str(&fs::read_to_string(game.join(MANIFEST)).ok()?).ok()
    }
    fn save(&self, game: &Path) -> Result<(), String> {
        let p = game.join(MANIFEST);
        fs::create_dir_all(p.parent().unwrap_or(game)).map_err(|e| e.to_string())?;
        fs::write(p, serde_json::to_string_pretty(self).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }
    /// Remembers a file that is about to be added, with the folders it needs
    fn add(&mut self, game: &Path, rel: &str) {
        self.files.insert(rel.to_string());
        let mut d = Path::new(rel).parent();
        while let Some(p) = d.filter(|p| !p.as_os_str().is_empty() && !game.join(p).exists()) {
            self.dirs.insert(slashes(p));
            d = p.parent();
        }
    }
}

fn slashes(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn is_config(rel: &str) -> bool {
    rel.starts_with("cfg/") || rel.contains("/configs/") || rel.ends_with(".ini")
}

fn hash(p: &Path) -> Result<String, String> {
    let mut sha = Sha256::new();
    std::io::copy(&mut fs::File::open(p).map_err(|e| e.to_string())?, &mut sha).map_err(|e| e.to_string())?;
    Ok(sha.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Our plugin and its settings: next to the exe when installed, in the repository when run from source
fn own_files() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.join("csgo")))
        .filter(|d| d.join("fragreplay.smx").exists())
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("csgo"))
}

pub fn status(hint: &str) -> Status {
    let Some(csgo) = find(hint) else { return Status::default() };
    let game = csgo.join("csgo");
    let own = own_files();
    let same = |a: PathBuf, b: PathBuf| matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b);
    let core = fs::read_to_string(game.join(CORE)).unwrap_or_default();
    Status {
        metamod: game.join(PACKAGES[0].mark).exists() && game.join("addons/metamod.vdf").exists(),
        sourcemod: game.join(PACKAGES[1].mark).exists(),
        plugin: PLUGIN.iter().all(|(from, to)| same(own.join(from), game.join(to))) && value(&core, VALUES[0].0).is_some_and(|(a, b)| &core[a..b] == VALUES[0].1),
        csgo: Some(csgo),
    }
}

/// A newer app brings a newer plugin: replaces the one that is in the game already
pub fn update(hint: &str) {
    let Some(game) = find(hint).map(|c| c.join("csgo")).filter(|g| g.join(PLUGIN[0].1).exists()) else { return };
    if status(hint).plugin || closed().is_err() { return; }
    for (from, to) in PLUGIN {
        if let Err(e) = fs::copy(own_files().join(from), game.join(to)) { log::warn!("{to}: {e}"); }
    }
}

/// Downloads Metamod and SourceMod from their official site and puts the plugin next to them.
/// `on`: stage ("metamod", "sourcemod", "plugin"), done and total bytes
pub fn run(hint: &str, on: &(dyn Fn(&'static str, u64, u64) + Sync)) -> Result<(), String> {
    let csgo = find(hint).ok_or(t!("CS:GO not found"))?;
    install(&csgo.join("csgo"), &|p, zip| {
        let mb = |v: f64| (v * 1048576.0) as u64;
        crate::rec::ffmpeg::download(p.url, zip, &|d, t| on(p.stage, mb(d), mb(t))).map_err(|e| t!("could not download {name}: {e}", name = p.stage, e))
    }, on)
}

fn closed() -> Result<(), String> {
    if crate::util::process_running("csgo.exe") { Err(t!("close CS:GO first").into()) } else { Ok(()) }
}

/// `get` puts the zip of a package at the given path
fn install(game: &Path, get: &dyn Fn(&Package, &Path) -> Result<(), String>, on: &(dyn Fn(&'static str, u64, u64) + Sync)) -> Result<(), String> {
    closed()?;
    let mut m = Manifest::load(game).unwrap_or_default();
    // on the game's drive, so the unpacked files are only moved
    let tmp = game.join("addons").join("fraglight_download");
    let addons = game.join("addons").exists();
    let res = PACKAGES.iter().filter(|p| !game.join(p.mark).exists()).try_for_each(|p| {
        on(p.stage, 0, 0);
        let _ = fs::remove_dir_all(&tmp);
        let files = tmp.join("files");
        fs::create_dir_all(&files).map_err(|e| e.to_string())?;
        if !addons { m.dirs.insert("addons".into()); }
        add_package(game, p, &tmp.join("package.zip"), &files, get, &mut m)
    });
    let _ = fs::remove_dir_all(&tmp);
    if !addons { let _ = fs::remove_dir(game.join("addons")); } // only when nothing came into it
    res?;

    on("plugin", 0, 1);
    let own = own_files();
    for (_, to) in PLUGIN { m.add(game, to); }
    m.save(game)?;
    for (from, to) in PLUGIN {
        let to = game.join(to);
        fs::create_dir_all(to.parent().unwrap_or(game)).map_err(|e| e.to_string())?;
        fs::copy(own.join(from), &to).map_err(|e| t!("could not write {path}: {e}", path = to.display(), e))?;
    }
    settings(game, &mut m)?;
    m.save(game)?;
    on("plugin", 1, 1);
    Ok(())
}

fn add_package(game: &Path, p: &Package, zip: &Path, files: &Path, get: &dyn Fn(&Package, &Path) -> Result<(), String>, m: &mut Manifest) -> Result<(), String> {
    get(p, zip)?;
    if hash(zip)? != p.sha256 {
        return Err(t!("the downloaded {name} is damaged or was swapped, nothing was installed", name = p.stage));
    }
    // tar of Windows 10 and later unpacks zip as well
    let mut cmd = Command::new("tar");
    cmd.arg("-xf").arg(zip).arg("-C").arg(files);
    crate::util::no_window(&mut cmd);
    if !cmd.status().is_ok_and(|s| s.success()) {
        return Err(t!("could not unpack {name}", name = p.stage));
    }
    let mut list = Vec::new();
    walk(files, files, &mut list);
    // files of the user stay, ours are written again: an interrupted install may have left half of one
    list.retain(|r| !game.join(r).exists() || (m.files.contains(r) && !is_config(r)));
    list.sort_by_key(|r| r == p.mark);
    for r in &list { m.add(game, r); }
    // before the first file, so that remove() also cleans up after a crash in the middle
    m.save(game)?;
    for r in &list {
        let to = game.join(r);
        fs::create_dir_all(to.parent().unwrap_or(game)).map_err(|e| e.to_string())?;
        fs::rename(files.join(r), &to).map_err(|e| t!("could not write {path}: {e}", path = to.display(), e))?;
        if is_config(r) { m.configs.insert(r.clone(), hash(&to)?); }
    }
    m.save(game)
}

fn walk(root: &Path, d: &Path, out: &mut Vec<String>) {
    for e in fs::read_dir(d).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { walk(root, &p, out) } else if let Ok(r) = p.strip_prefix(root) { out.push(slashes(r)) }
    }
}

/// Place of the value in a line `"key"   "value"`
fn value(text: &str, key: &str) -> Option<(usize, usize)> {
    let quoted = format!("\"{key}\"");
    let mut at = 0;
    for l in text.split_inclusive('\n') {
        if l.trim_start().starts_with(&quoted) {
            let from = l.find(&quoted)? + quoted.len();
            let a = from + l[from..].find('"')? + 1;
            return Some((at + a, at + a + l[a..].find('"')?));
        }
        at += l.len();
    }
    None
}

fn settings(game: &Path, m: &mut Manifest) -> Result<(), String> {
    let p = game.join(CORE);
    let old = fs::read_to_string(&p).map_err(|e| t!("could not read {path}: {e}", path = p.display(), e))?;
    let mut text = old.clone();
    let ours = m.files.contains(CORE);
    for (k, v) in VALUES {
        match value(&text, k) {
            Some((a, b)) if &text[a..b] != v => {
                if !ours { m.values.entry(k.into()).or_insert_with(|| text[a..b].to_string()); }
                text.replace_range(a..b, v);
            }
            Some(_) => {}
            None => return Err(t!("{path} has no {k}: this SourceMod is too old", path = p.display(), k)),
        }
    }
    if text != old {
        let backup = p.with_extension(format!("cfg.{BACKUP}"));
        if !ours && !backup.exists() { fs::copy(&p, &backup).map_err(|e| e.to_string())?; }
        m.save(game)?;
        fs::write(&p, text).map_err(|e| e.to_string())?;
        if ours { m.configs.insert(CORE.into(), hash(&p)?); }
    }
    Ok(())
}

/// Takes out exactly the files that run() added
pub fn remove(hint: &str) -> Result<(), String> {
    let csgo = find(hint).ok_or(t!("CS:GO not found"))?;
    uninstall(&csgo.join("csgo"))
}

fn uninstall(game: &Path) -> Result<(), String> {
    closed()?;
    let m = Manifest::load(game).ok_or(t!("FragLight added nothing to this game folder"))?;
    if !m.values.is_empty() && let Ok(mut text) = fs::read_to_string(game.join(CORE)) {
        for (k, v) in &m.values {
            if let Some((a, b)) = value(&text, k) { text.replace_range(a..b, v); }
        }
        fs::write(game.join(CORE), text).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(game.join(CORE).with_extension(format!("cfg.{BACKUP}")));
    }
    for r in &m.files {
        // the manifest is a file anybody can edit: nothing outside of the game folder
        if Path::new(r).components().any(|c| !matches!(c, std::path::Component::Normal(_))) { continue; }
        let p = game.join(r);
        if !p.exists() || m.configs.get(r).is_some_and(|h| hash(&p).ok().as_ref() != Some(h)) { continue; }
        fs::remove_file(&p).map_err(|e| t!("could not delete {path}: {e}", path = p.display(), e))?;
    }
    // the data of the last recording
    let _ = fs::remove_dir_all(game.join("addons/sourcemod/data/fragreplay"));
    let _ = fs::remove_file(game.join(MANIFEST));
    // deepest first; a folder that holds something else stays
    for d in m.dirs.iter().rev() {
        if Path::new(d).components().all(|c| matches!(c, std::path::Component::Normal(_))) { let _ = fs::remove_dir(game.join(d)); }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_values() {
        let t = "// \"DisableAutoUpdate\" is explained here\r\n\t\"DisableAutoUpdate\"\t\t\"no\"\r\n";
        let (a, b) = value(t, "DisableAutoUpdate").unwrap();
        assert_eq!(&t[a..b], "no");
        assert_eq!(value(t, "Missing"), None);
    }

    // Folder with the two official zips: CLIPFORGE_CSGO_ZIPS, an empty work folder: CLIPFORGE_CSGO_FAKE
    #[test]
    #[ignore]
    fn adds_and_removes() {
        let zips = PathBuf::from(std::env::var("CLIPFORGE_CSGO_ZIPS").unwrap());
        let root = PathBuf::from(std::env::var("CLIPFORGE_CSGO_FAKE").unwrap());
        let get = |p: &Package, to: &Path| fs::copy(zips.join(p.url.rsplit('/').next().unwrap()), to).map(|_| ()).map_err(|e| e.to_string());
        let all = |d: &Path| { let mut v = Vec::new(); walk(d, d, &mut v); v.sort(); v };
        let fresh = |name: &str| {
            let d = root.join(name);
            assert!(!d.exists(), "{} is in the way", d.display());
            fs::create_dir_all(d.join("csgo/cfg")).unwrap();
            fs::write(d.join("csgo.exe"), "").unwrap();
            fs::write(d.join("csgo/cfg/game.cfg"), "x").unwrap();
            d
        };

        // an empty game: everything comes and goes
        let d = fresh("empty");
        let (hint, game) = (d.to_str().unwrap(), d.join("csgo"));
        assert!(!status(hint).metamod && !status(hint).ready());
        // a swapped package leaves nothing behind
        assert!(install(&game, &|_, to| fs::write(to, "other").map_err(|e| e.to_string()), &|_, _, _| {}).is_err());
        assert_eq!(all(&game), ["cfg/game.cfg"]);
        install(&game, &get, &|_, _, _| {}).unwrap();
        assert!(status(hint).ready(), "{:?}", status(hint));
        println!("{} files added", all(&game).len() - 1);
        install(&game, &get, &|_, _, _| {}).unwrap();
        fs::write(game.join("addons/sourcemod/configs/admins_simple.ini"), "mine").unwrap();
        remove(hint).unwrap();
        assert_eq!(all(&game), ["addons/sourcemod/configs/admins_simple.ini", "cfg/game.cfg"]);

        // somebody's own SourceMod: only our plugin comes, their settings return
        let d = fresh("own");
        let (hint, game) = (d.to_str().unwrap(), d.join("csgo"));
        let core = "\"Core\"\n{\n\t\"DisableAutoUpdate\"\t\"no\"\n\t\"FollowCSGOServerGuidelines\"\t\"yes\"\n}\n";
        for (f, t) in [(PACKAGES[0].mark, "theirs"), (PACKAGES[1].mark, "theirs"), ("addons/metamod.vdf", "theirs"), (CORE, core), ("addons/sourcemod/plugins/other.smx", "theirs")] {
            fs::create_dir_all(game.join(f).parent().unwrap()).unwrap();
            fs::write(game.join(f), t).unwrap();
        }
        let before = all(&game);
        install(&game, &|_, _| Err("nothing to download".into()), &|_, _, _| {}).unwrap();
        assert!(status(hint).ready());
        assert_eq!(all(&game).len(), before.len() + PLUGIN.len() + 2); // manifest and backup
        remove(hint).unwrap();
        assert_eq!(all(&game), before);
        assert_eq!(fs::read_to_string(game.join(CORE)).unwrap(), core);
        assert!(!game.join("addons/sourcemod/data").exists());
    }
}
