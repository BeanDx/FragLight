// "Mega quality": CS2 won't draw a frame bigger than the desktop. Windows shrinks a window larger
// than the screen and the game then falls back to the screen resolution. So while recording we
// switch the display to a bigger mode (AMD VSR / NVIDIA DSR provide modes above native) and switch
// back afterwards.
//
// The mode is changed dynamically, not written to the registry (dwflags = 0), so even after a reboot
// or crash Windows goes back to normal. There's also a marker file: if the app died mid-recording,
// the resolution is restored on next launch (same idea as the CS2 video settings in reshade.rs).
use std::{fs, path::PathBuf};


use windows_sys::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplaySettingsW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT, DM_PELSWIDTH,
    ENUM_CURRENT_SETTINGS,
};

// room for the border and title bar of the game window (it runs -windowed)
const PAD_W: u32 = 32;
const PAD_H: u32 = 80;

fn marker() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("clipforge").join("display_raised")
}

fn devmode() -> DEVMODEW {
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    dm
}

pub fn current() -> Option<(u32, u32)> {
    let mut dm = devmode();
    let ok = unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm) } != 0;
    ok.then_some((dm.dmPelsWidth, dm.dmPelsHeight))
}

// every mode of the primary display (with VSR/DSR, including ones above native)
fn modes() -> Vec<(u32, u32)> {
    let mut v = Vec::new();
    let mut dm = devmode();
    let mut i = 0;
    while unsafe { EnumDisplaySettingsW(std::ptr::null(), i, &mut dm) } != 0 {
        if !v.contains(&(dm.dmPelsWidth, dm.dmPelsHeight)) { v.push((dm.dmPelsWidth, dm.dmPelsHeight)); }
        i += 1;
    }
    v
}

fn fits((sw, sh): (u32, u32), w: u32, h: u32) -> bool {
    sw >= w + PAD_W && sh >= h + PAD_H
}

// smallest mode that fits a w×h game window with its border
pub fn pick(modes: &[(u32, u32)], w: u32, h: u32) -> Option<(u32, u32)> {
    modes.iter().copied().filter(|&m| fits(m, w, h)).min_by_key(|&(a, b)| a as u64 * b as u64)
}

pub fn can_fit(w: u32, h: u32) -> bool {
    current().is_some_and(|c| fits(c, w, h)) || pick(&modes(), w, h).is_some()
}

// Raise the display resolution to fit a w×h game window. Ok(None): the screen is already big enough,
// Ok(Some): what we switched to, Err: no suitable mode (VSR/DSR off) or the driver refused.
pub fn raise_for(w: u32, h: u32) -> Result<Option<(u32, u32)>, String> {
    if current().is_some_and(|c| fits(c, w, h)) { return Ok(None); }
    let (mw, mh) = pick(&modes(), w, h).ok_or(t!("no display mode above native (VSR / DSR is off)"))?;
    let mut dm = devmode();
    dm.dmPelsWidth = mw;
    dm.dmPelsHeight = mh;
    dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
    let _ = fs::create_dir_all(marker().parent().unwrap_or(&std::env::temp_dir()));
    let _ = fs::write(marker(), format!("{mw}x{mh}"));
    let r = unsafe { ChangeDisplaySettingsExW(std::ptr::null(), &dm, std::ptr::null_mut(), 0, std::ptr::null()) };
    if r != DISP_CHANGE_SUCCESSFUL {
        let _ = fs::remove_file(marker());
        return Err(t!("the driver didn't switch the display to {mw}x{mh} (code {r})", mw, mh, r));
    }
    Ok(Some((mw, mh)))
}

// Restore the normal resolution (from the registry) if we raised it
pub fn restore() {
    if !marker().exists() { return; }
    unsafe { ChangeDisplaySettingsExW(std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), 0, std::ptr::null()) };
    let _ = fs::remove_file(marker());
}

// For the Mega quality panel: current screen, what it would switch to for a width×height game window
// (already the doubled frame), and whose GPU it is, since that decides where VSR / DSR is enabled
#[derive(Debug, Clone)]
pub struct UltraCheck {
    pub screen: Option<(u32, u32)>,
    pub mode: Option<(u32, u32)>,
    /// the biggest mode above the current screen, if there is one: VSR / DSR is on
    pub biggest: Option<(u32, u32)>,
    pub fits_now: bool,
    pub vendor: &'static str, // "amd" | "nvidia" | "intel" | "other"
    pub gpu: Option<String>,
}

fn biggest(modes: &[(u32, u32)], (sw, sh): (u32, u32)) -> Option<(u32, u32)> {
    modes.iter().copied().filter(|m| m.0 > sw && m.1 > sh).max_by_key(|&(a, b)| a as u64 * b as u64)
}

fn vendor_of(name: &str) -> &'static str {
    let n = name.to_lowercase();
    if n.contains("nvidia") || n.contains("geforce") || n.contains("rtx") || n.contains("quadro") { "nvidia" }
    else if n.contains("amd") || n.contains("radeon") { "amd" }
    else if n.contains("intel") { "intel" }
    else { "other" }
}

    // primary GPU: a discrete one wins over integrated Intel and the "Microsoft Basic Display Adapter"
fn main_gpu(names: &[String]) -> Option<String> {
    let rank = |n: &String| match vendor_of(n) { "nvidia" | "amd" => 0, "intel" => 1, _ => 2 };
    names.iter().min_by_key(|n| rank(n)).cloned()
}

pub fn ultra_check(width: u32, height: u32) -> UltraCheck {
    let (screen, modes) = (current(), modes());
    let fits_now = screen.is_some_and(|c| fits(c, width, height));
    let gpu = main_gpu(&crate::rec::preflight::gpu_names());
    UltraCheck {
        screen,
        mode: if fits_now { None } else { pick(&modes, width, height) },
        biggest: screen.and_then(|s| biggest(&modes, s)),
        fits_now,
        vendor: gpu.as_deref().map_or("other", vendor_of),
        gpu,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // read-only: shows what this PC has (cargo test -- --ignored --nocapture)
    #[test]
    #[ignore]
    fn show_modes_here() {
        println!("current {:?}", current());
        println!("4:3 x2 -> {:?}, 1080p x2 -> {:?}", pick(&modes(), 2560, 1920), pick(&modes(), 3840, 2160));
        println!("can_fit 4:3 {} 1080p {}", can_fit(2560, 1920), can_fit(3840, 2160));
    }

    #[test]
    fn main_gpu_prefers_discrete() {
        let l = vec!["Intel(R) UHD Graphics 770".to_string(), "AMD Radeon RX 9070 GRE".to_string()];
        assert_eq!(main_gpu(&l).as_deref(), Some("AMD Radeon RX 9070 GRE"));
        assert_eq!(vendor_of("NVIDIA GeForce RTX 4070"), "nvidia");
        assert_eq!(vendor_of("Microsoft Basic Display Adapter"), "other");
    }

    #[test]
    fn picks_smallest_mode_that_fits_the_window() {
        let m = [(1920, 1080), (2560, 1440), (3840, 2160), (5120, 2880), (7680, 4320)];
        // 4:3 1280×960 doubled is 2560×1920: needs a screen taller than 1920 plus the border
        assert_eq!(pick(&m, 2560, 1920), Some((3840, 2160)));
        // 1080p doubled is 3840×2160: a bordered window doesn't fit a 4K screen
        assert_eq!(pick(&m, 3840, 2160), Some((5120, 2880)));
        // without VSR only the native mode
        assert_eq!(pick(&[(1920, 1080)], 2560, 1920), None);
        // DSR up to 4x is on, and still too small for 1080p doubled in a window
        let m = [(1920, 1080), (1280, 1440), (2880, 1620), (3840, 2160)];
        assert_eq!((pick(&m, 3840, 2160), biggest(&m, (1920, 1080))), (None, Some((3840, 2160))));
        assert_eq!(biggest(&[(1920, 1080), (1280, 1440)], (1920, 1080)), None);
    }
}
