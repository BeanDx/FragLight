// HLAE is the recording engine (hooks into CS2: camera, video capture, sky, masks). Nobody has to
// install it by hand: we keep our own copy of the latest GitHub release (advancedfx/advancedfx) in
// %LOCALAPPDATA%\clipforge\hlae, which runs without installing and without admin rights.
// The HLAE hook is tied to the CS2 build: after a game update the old HLAE crashes on launch
// ("Problem in ...addresses.cpp"), and a fixed HLAE usually ships the same day. So on app start
// and before every recording we compare the release tag and update our copy.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

use crate::rec::ffmpeg::download;
use crate::rec::render::no_window;

pub fn own_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("clipforge").join("hlae")
}

// tag of the downloaded copy (v2.193.2), stored in a file next to HLAE.exe
const VERSION_FILE: &str = "clipforge_version.txt";

fn agent(redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(redirects)
        .timeout_global(Some(std::time::Duration::from_secs(10)))
        .build()
        .into()
}

struct Release {
    tag: String,
    url: String,
    // SHA-256 of the zip as GitHub knows it; the API has it, the redirect doesn't
    sha256: Option<String>,
}

// The latest release: via the GitHub API, or if that's rate limited, via the
// releases/latest redirect to the tag (v2.192.10 -> hlae_2_192_10.zip)
fn latest_release() -> Result<Release, String> {
    if let Ok(mut r) = agent(5).get("https://api.github.com/repos/advancedfx/advancedfx/releases/latest")
        .header("User-Agent", "clipforge").call()
    {
        if let Ok(text) = r.body_mut().read_to_string() {
            if let Ok(j) = serde_json::from_str::<serde_json::Value>(&text) {
                let tag = j["tag_name"].as_str().unwrap_or_default().to_string();
                let zip = j["assets"].as_array().into_iter().flatten()
                    .filter_map(|a| Some((a["name"].as_str()?.to_lowercase(), a["browser_download_url"].as_str()?, a["digest"].as_str())))
                    .find(|(n, ..)| n.starts_with("hlae_") && n.ends_with(".zip"));
                if let (Some((_, url, digest)), false) = (zip, tag.is_empty()) {
                    let sha256 = digest.and_then(|d| d.strip_prefix("sha256:")).map(str::to_lowercase);
                    return Ok(Release { tag, url: url.to_string(), sha256 });
                }
            }
        }
    }
    let r = agent(0).get("https://github.com/advancedfx/advancedfx/releases/latest").call().map_err(|e| e.to_string())?;
    let loc = r.headers().get("location").and_then(|v| v.to_str().ok()).ok_or(t!("no HLAE release link"))?;
    let tag = loc.rsplit('/').next().ok_or(t!("no HLAE release tag"))?;
    let name = format!("hlae_{}.zip", tag.trim_start_matches('v').replace('.', "_"));
    Ok(Release { tag: tag.to_string(), url: format!("https://github.com/advancedfx/advancedfx/releases/download/{tag}/{name}"), sha256: None })
}

fn sha256(p: &Path) -> Result<String, String> {
    let mut sha = Sha256::new();
    std::io::copy(&mut fs::File::open(p).map_err(|e| e.to_string())?, &mut sha).map_err(|e| e.to_string())?;
    Ok(sha.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn find_hlae(dir: &Path) -> Option<PathBuf> {
    for e in fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() { if let Some(f) = find_hlae(&p) { return Some(f); } }
        else if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("HLAE.exe")) { return Some(p); }
    }
    None
}

fn fetch(dir: &Path, rel: &Release, on: &dyn Fn(f64, f64)) -> Result<PathBuf, String> {
    let tmp = dir.with_file_name("hlae_download");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let zip = tmp.join("hlae.zip");
    download(&rel.url, &zip, on)?;
    // a broken or swapped download never replaces the copy that works
    if let Some(want) = &rel.sha256 && sha256(&zip)? != *want {
        let _ = fs::remove_dir_all(&tmp);
        return Err(t!("the downloaded HLAE is damaged, try again").into());
    }
    let unpack = tmp.join("unpack");
    fs::create_dir_all(&unpack).map_err(|e| e.to_string())?;
    // tar on Windows 10+ unpacks zip too
    let mut cmd = Command::new("tar");
    cmd.arg("-xf").arg(&zip).arg("-C").arg(&unpack);
    no_window(&mut cmd);
    if !cmd.status().map(|s| s.success()).unwrap_or(false) { return Err(t!("could not unpack HLAE").into()); }
    let exe = find_hlae(&unpack).ok_or(t!("no HLAE.exe in the archive"))?;
    // Move the old copy aside as a whole first: if its hook is loaded into a running CS2 the rename
    // fails and the old copy stays usable (deleting file by file would leave a half-empty folder)
    let new = exe.parent().ok_or(t!("invalid HLAE archive"))?.to_path_buf();
    let old = dir.with_file_name("hlae_old");
    let _ = fs::remove_dir_all(&old);
    if dir.exists() {
        fs::rename(dir, &old).map_err(|e| t!("HLAE is busy right now (close CS2): {e}", e))?;
    }
    if let Err(e) = fs::rename(&new, dir) {
        let _ = fs::rename(&old, dir);
        return Err(e.to_string());
    }
    // carry over the ffmpeg we downloaded into the old copy's ffmpeg\bin (the HLAE zip has only
    // a readme in its ffmpeg folder)
    let ff = dir.join("ffmpeg").join("bin");
    if !ff.exists() && old.join("ffmpeg").join("bin").exists() {
        let _ = fs::create_dir_all(dir.join("ffmpeg"));
        let _ = fs::rename(old.join("ffmpeg").join("bin"), &ff);
    }
    let _ = fs::remove_dir_all(&old);
    let _ = fs::remove_dir_all(&tmp);
    let _ = fs::write(dir.join(VERSION_FILE), &rel.tag);
    Ok(dir.join("HLAE.exe"))
}

// HLAE path matching the current CS2. Our own copy of the latest release comes first: its tag is
// checked against GitHub and a new release gets downloaded (progress via hlae-progress, MB).
// If GitHub is unreachable or the download fails, use what we have: our copy, the path from
// settings or HLAE from the usual places (so it works offline too).
pub fn ensure_hlae(app: super::host::Sink, current: String) -> Result<String, String> {
    (move || {
        let dir = own_dir();
        let own = dir.join("HLAE.exe");
        let have = fs::read_to_string(dir.join(VERSION_FILE)).map(|t| t.trim().to_string()).ok();
        let fallback = || {
            if own.exists() { return Some(own.to_string_lossy().into_owned()); }
            crate::rec::music::locate_hlae(current.clone())
        };
        let rel = match latest_release() {
            Ok(r) => r,
        Err(e) => return fallback().ok_or(t!("couldn't get the latest HLAE version: {e}", e)),
        };
        if own.exists() && have.as_deref() == Some(rel.tag.as_str()) {
            return Ok(own.to_string_lossy().into_owned());
        }
        let on = |done: f64, total: f64| { let _ = super::host::emit(&app, "hlae-progress", (done, total)); };
        match fetch(&dir, &rel, &on) {
            Ok(p) => Ok(p.to_string_lossy().into_owned()),
            Err(e) => fallback().ok_or(e),
        }
    })()
}

#[cfg(test)]
mod tests {
    use super::*;

    // network: cargo test --lib hlae -- --ignored
    #[test]
    #[ignore]
    fn update_keeps_ffmpeg_and_writes_tag() {
        let root = std::env::temp_dir().join("cf_hlae_test");
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("hlae");
        fs::create_dir_all(dir.join("ffmpeg").join("bin")).unwrap();
        fs::write(dir.join("ffmpeg").join("bin").join("ffmpeg.exe"), b"x").unwrap();
        fs::write(dir.join(VERSION_FILE), "v0.0.1").unwrap();
        let mut rel = latest_release().unwrap();
        // a wrong hash leaves the old copy alone
        let good = rel.sha256.replace("0".repeat(64)).expect("GitHub gave no hash");
        assert!(fetch(&dir, &rel, &|_, _| {}).is_err());
        assert_eq!(fs::read_to_string(dir.join(VERSION_FILE)).unwrap(), "v0.0.1");
        rel.sha256 = Some(good);
        let exe = fetch(&dir, &rel, &|_, _| {}).unwrap();
        assert!(exe.exists());
        assert!(dir.join("x64").join("AfxHookSource2.dll").exists());
        assert_eq!(fs::read_to_string(dir.join(VERSION_FILE)).unwrap(), rel.tag);
        assert!(dir.join("ffmpeg").join("bin").join("ffmpeg.exe").exists());
        assert!(!root.join("hlae_old").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
