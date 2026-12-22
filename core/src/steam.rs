// Steam on this PC: install folder, accounts, CS2 path and playtime.
use crate::util::no_window;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CS2_REL: &str = r"steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe";

// Registry value via `reg query`: everything after the value type ("SteamPath  REG_SZ  c:/program files (x86)/steam")
pub fn reg(key: &str, val: &str) -> Option<String> {
    let mut cmd = Command::new("reg");
    cmd.args(["query", key, "/v", val]);
    no_window(&mut cmd);
    let out = String::from_utf8_lossy(&cmd.output().ok()?.stdout).to_string();
    let line = out.lines().find(|l| l.contains(val))?;
    let at = line.find("REG_")?;
    let rest = &line[at..];
    let v = rest[rest.find(char::is_whitespace)?..].trim();
    (!v.is_empty()).then(|| v.to_string())
}

pub fn steam_root() -> String {
    reg(r"HKCU\Software\Valve\Steam", "SteamPath").unwrap_or_else(|| r"C:\Program Files (x86)\Steam".into())
}

// Steam accounts on this PC (SteamID64): the running one first (ActiveUser in the registry),
// then the rest from loginusers.vdf
pub fn steam_ids() -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    if let Some(hex) = reg(r"HKCU\Software\Valve\Steam\ActiveProcess", "ActiveUser") {
        if let Ok(acc) = u64::from_str_radix(hex.trim_start_matches("0x"), 16) {
            if acc > 0 {
                ids.push((76561197960265728u64 + acc).to_string());
            }
        }
    }
    if let Ok(vdf) = fs::read_to_string(Path::new(&steam_root()).join("config").join("loginusers.vdf")) {
        for l in vdf.lines() {
            let t = l.trim().trim_matches('"');
            if t.len() == 17 && t.starts_with("7656") && t.chars().all(|c| c.is_ascii_digit()) && !ids.iter().any(|x| x == t) {
                ids.push(t.to_string());
            }
        }
    }
    ids
}

// Steam library folders: Steam itself plus every "path" in steamapps\libraryfolders.vdf
fn libraries(root: &Path) -> Vec<PathBuf> {
    let mut v = vec![root.to_path_buf()];
    let vdf = fs::read_to_string(root.join(r"steamapps\libraryfolders.vdf")).unwrap_or_default();
    for line in vdf.lines() {
        let l = line.trim();
        if !l.starts_with("\"path\"") {
            continue;
        }
        // "path"		"D:\\SteamLibrary"
        let parts: Vec<&str> = l.split('"').filter(|s| !s.trim().is_empty()).collect();
        if let Some(p) = parts.get(1) {
            let p = PathBuf::from(p.replace("\\\\", "\\"));
            if !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}

/// First Steam library that has this file or folder (path from the library's root)
pub fn find_file(rel: &str) -> Option<PathBuf> {
    let root = PathBuf::from(steam_root().replace('/', "\\"));
    let mut libs = libraries(&root);
    // fallbacks for when Steam isn't where the registry says
    for d in ['C', 'D', 'E', 'F'] {
        libs.push(PathBuf::from(format!(r"{d}:\Program Files (x86)\Steam")));
        libs.push(PathBuf::from(format!(r"{d}:\SteamLibrary")));
        libs.push(PathBuf::from(format!(r"{d}:\Steam")));
    }
    libs.iter().map(|l| l.join(rel)).find(|p| p.exists())
}

pub fn find_cs2() -> Option<String> {
    find_file(CS2_REL).map(|p| p.to_string_lossy().into_owned())
}

pub fn persona(root: &str, id: &str) -> String {
    let Ok(raw) = fs::read(Path::new(root).join("config").join("loginusers.vdf")) else { return String::new() };
    let vdf = String::from_utf8_lossy(&raw);
    let Some(at) = vdf.find(&format!("\"{id}\"")) else { return String::new() };
    vdf[at..]
        .lines()
        .take(12)
        .find(|l| l.trim_start().starts_with("\"PersonaName\""))
        .and_then(|l| l.split('"').nth(3))
        .unwrap_or("")
        .to_string()
}

// CS2 playtime from localconfig.vdf of the active account: total and last 2 weeks, in minutes
#[derive(Serialize, Default, Clone, Debug)]
pub struct Playtime {
    pub total: u64,
    pub two_weeks: u64,
    pub last_played: u64, // unix seconds
    pub name: String,
    pub steamid: String,
}

pub fn playtime() -> Playtime {
    let ids = steam_ids();
    let root = steam_root();
    for id in ids {
        let Ok(n) = id.parse::<u64>() else { continue };
        let acc = n.saturating_sub(76561197960265728);
        let p = Path::new(&root).join("userdata").join(acc.to_string()).join("config").join("localconfig.vdf");
    // the file can have non-UTF-8 strings (names, nicks), so read it lossily
        let Ok(raw) = fs::read(&p) else { continue };
        let text = String::from_utf8_lossy(&raw);
    // "730" shows up in several sections, we need the one with playtime;
    // the block runs from "730" to its closing brace (nested blocks counted by depth)
        let block_at = |at: usize| {
            let mut depth = 0i32;
            let mut out = Vec::new();
            for l in text[at..].lines().skip(1) {
                let t = l.trim();
                if t == "{" {
                    depth += 1;
                    continue;
                }
                if t == "}" {
                    depth -= 1;
                    if depth <= 0 {
                        break;
                    }
                    continue;
                }
                if depth == 1 {
                    out.push(l);
                }
                if out.len() > 200 {
                    break;
                }
            }
            out.join("\n")
        };
        let Some(block) = text
            .match_indices("\"730\"")
            .map(|(at, _)| block_at(at))
            .find(|b| b.lines().any(|l| l.trim_start().starts_with("\"Playtime\"")))
        else {
            continue;
        };
        let val = |k: &str| {
            block
                .lines()
                .find(|l| l.trim_start().starts_with(&format!("\"{k}\"")))
                .and_then(|l| l.split('"').nth(3))
                .and_then(|x| x.parse::<u64>().ok())
                .unwrap_or(0)
        };
        let pt = Playtime {
            total: val("Playtime"),
            two_weeks: val("Playtime2wks"),
            last_played: val("LastPlayed"),
            name: persona(&root, &id),
            steamid: id.clone(),
        };
        if pt.total > 0 {
            return pt;
        }
    }
    Playtime::default()
}
