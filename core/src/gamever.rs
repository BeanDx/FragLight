// CS2 build watcher. Maps, weapon models and sounds re-export themselves when their vpk changes and HLAE
// updates before every render, but the skin catalog and the lobby offsets only refreshed on a timer.
// When the game build changes, both are refreshed at once instead of waiting for them to go stale.
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Build {
    /// "1.42.0.2"
    pub patch: String,
    /// Steam client version, changes with every update
    pub client: String,
    /// "Dec 16 2026"
    pub date: String,
}

fn parse(inf: &str) -> Option<Build> {
    let get = |k: &str| inf.lines().find_map(|l| l.trim().strip_prefix(k)?.strip_prefix('=')).map(|v| v.trim().to_string());
    Some(Build { patch: get("PatchVersion").unwrap_or_default(), client: get("ClientVersion")?, date: get("VersionDate").unwrap_or_default() })
}

/// Installed game build from game\csgo\steam.inf
pub fn read(cs2: &str) -> Option<Build> {
    let inf = crate::s2v::csgo_dir(cs2)?.join("steam.inf");
    parse(&fs::read_to_string(inf).ok()?)
}

fn stamp_file() -> PathBuf {
    crate::util::data_dir().join("game_build.txt")
}

/// Compares the installed build with the one seen last time. On a change the skin catalog and the lobby
/// offsets are refreshed. Returns the build and whether it changed (not on the very first run).
pub fn sync(cs2: &str) -> Option<(Build, bool)> {
    let b = read(cs2)?;
    let seen = fs::read_to_string(stamp_file()).ok().map(|s| s.trim().to_string());
    let changed = seen.as_deref().is_some_and(|s| s != b.client);
    if changed {
        let _ = crate::skincat::refresh();
        crate::lobby::forget_offsets();
    }
    if seen.as_deref() != Some(b.client.as_str()) {
        let _ = fs::create_dir_all(crate::util::data_dir());
        let _ = fs::write(stamp_file(), &b.client);
    }
    Some((b, changed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steam_inf() {
        let b = parse("ClientVersion=2000955\r\nServerVersion=2000955\r\nPatchVersion=1.42.0.2\r\nVersionDate=Dec 16 2026\r\n").unwrap();
        assert_eq!((b.patch.as_str(), b.client.as_str(), b.date.as_str()), ("1.42.0.2", "2000955", "Dec 16 2026"));
        assert!(parse("ProductName=cs2").is_none());
    }
}
