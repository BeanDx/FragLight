// Clip settings (video, effects, camera, sound), same field format as the cf-clip key.
// Stored in clip.json. With nothing saved, the video format comes from the default video settings.
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Fx {
    pub slowmo: bool,
    pub damage: bool,
    pub xray: bool,
    pub hide_demo_ui: bool,
    /// full: the game's HUD, match: ClipForge HUD, game: as in game (mirv_pov), killfeed: killfeed only
    pub hud: String,
    pub keys: bool,
    /// the player's name in the video when its moments belong to several players
    pub nick: bool,
    pub cam_victim: bool,
    pub replay_mark: bool,
    pub replay_voice: bool,
    pub voice_tail: bool,
    /// plates of whoever is talking, drawn by the game itself (only with the "game" HUD)
    pub voice_hud: bool,
    pub cam_orbit: bool,
    pub kill_flash: bool,
    pub flash_color: String,
    pub hs_zoom: bool,
    /// edit pack: punch-in and glitch on kills, cinema bars, color grade with glow
    pub edit_fx: bool,
    /// and its parts: the last kill from the side, the hit on the kill, cinema bars, cold color
    pub edit_side: bool,
    pub edit_hit: bool,
    pub edit_bars: bool,
    pub edit_color: bool,
    /// the flight into the player's head at the start, and the lyrics of the track in the map
    pub edit_fly: bool,
    pub edit_words: bool,
    pub rtx: bool,
    pub ultra: bool,
    /// the recording is lit anew (rec/light.rs), and it has rained there
    pub light: bool,
    pub rain: bool,
    pub potato: bool,
    /// Pixel world (rec/pixel.rs) and its parts
    pub pixel: bool,
    pub pixel_weapons: bool,
    pub pixel_hud: bool,
    pub pixel_sounds: bool,
    /// 0: no music, otherwise the track number
    pub pixel_track: u32,
    /// who gets another model (rec/actors.rs): none, enemies, mates, all
    pub actors_who: String,
    /// and which one: wheelchair, fat, thin, bike, mix
    pub actors_look: String,
}

impl Fx {
    /// Some players get another model
    pub fn dressed(&self) -> bool {
        matches!(self.actors_who.as_str(), "enemies" | "mates" | "all")
    }
    pub fn pixel_parts(&self) -> crate::rec::pixel::Parts {
        crate::rec::pixel::Parts { weapons: self.pixel && self.pixel_weapons, hud: self.pixel && self.pixel_hud, sounds: self.pixel && self.pixel_sounds, actors: self.dressed() }
    }
    /// HUD of the recording: the pixel one is drawn over the game's own full HUD
    /// The spectator panel says whose moment it is, every other HUD doesn't
    pub fn hud_has_name(&self) -> bool {
        self.hud_mode() == "full" && !self.pixel_parts().hud
    }
    pub fn hud_mode(&self) -> &str {
        if self.pixel_parts().hud { "full" } else { &self.hud }
    }
}

impl Default for Fx {
    fn default() -> Self {
        Fx {
            slowmo: false,
            damage: false,
            xray: false,
            hide_demo_ui: true,
            hud: "full".into(),
            keys: false,
            nick: true,
            cam_victim: true,
            replay_mark: true,
            replay_voice: false,
            voice_tail: true,
            voice_hud: true,
            cam_orbit: false,
            kill_flash: false,
            flash_color: "pink".into(),
            hs_zoom: false,
            edit_fx: false,
            edit_side: true,
            edit_hit: true,
            edit_bars: true,
            edit_color: true,
            edit_fly: true,
            edit_words: true,
            rtx: false,
            ultra: false,
            light: false,
            rain: false,
            potato: false,
            pixel: false,
            pixel_weapons: true,
            pixel_hud: true,
            pixel_sounds: true,
            pixel_track: 1,
            actors_who: "none".into(),
            actors_look: "wheelchair".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Pad {
    pub before: f64,
    pub after: f64,
}
impl Default for Pad {
    fn default() -> Self {
        Pad { before: 1.5, after: 2.0 }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Viewmodel {
    pub fov: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub bob: bool,
}
impl Default for Viewmodel {
    fn default() -> Self {
        Viewmodel { fov: 68.0, x: 2.5, y: 0.0, z: -1.5, bob: false }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Merge {
    pub on: bool,
    pub keep: bool,
}
impl Default for Merge {
    fn default() -> Self {
        Merge { on: true, keep: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ClipSettings {
    pub fx: Fx,
    /// none | all | team | enemy
    pub voice: String,
    pub fps: u32,
    pub blur: bool,
    pub blur_samples: u32,
    pub blur_short: bool,
    /// length of the trail in 60ths of a second, like on the CS:GO tab. 0: settings from before it could be chosen
    #[serde(default = "no_len")]
    pub blur_len: f32,
    pub fov: u32,
    pub aspect: String,
    pub stretch: bool,
    pub res_id: String,
    pub trim: bool,
    pub pad: Pad,
    pub vm: Viewmodel,
    pub use_gpu: bool,
        pub merge: Merge,
    /// a light copy next to the video, for phones and messengers
    pub phone: bool,
    pub cut_gaps: bool,
    pub tail_secs: u32,
    /// track picked on the Sound step and its loudness, 0..1
    pub music: Option<crate::music::Track>,
    pub music_vol: f32,
}

impl Default for ClipSettings {
    fn default() -> Self {
        ClipSettings {
            fx: Fx::default(),
            voice: "none".into(),
            fps: 120,
            blur: true,
            blur_samples: 3,
            blur_short: false,
            blur_len: 1.0,
            fov: 90,
            aspect: "16:9".into(),
            stretch: true,
            res_id: "1920x1080".into(),
            trim: true,
            pad: Pad::default(),
            vm: Viewmodel::default(),
            use_gpu: true,
            merge: Merge::default(),
            phone: false,
            cut_gaps: true,
            tail_secs: 4,
            music: None,
            music_vol: 0.45,
        }
    }
}

/// Resolution presets: id → (Mbit/s for the size estimate, crf)
pub fn bitrate(res_id: &str) -> (u32, u32) {
    match res_id {
        "1280x720" => (12, 20),
        "1920x1080" => (20, 18),
        "2560x1440" => (40, 16),
        "3840x2160" => (80, 15),
        "960x720" => (10, 20),
        "1280x960" => (14, 18),
        "1440x1080" => (16, 17),
        "1600x1200" => (18, 17),
        "1080x1080" => (16, 18),
        "1080x1920" => (20, 18),
        "720x1280" => (12, 20),
        _ => (20, 18),
    }
}

pub const BLUR_SAMPLES: [u32; 3] = [3, 6, 12];
pub const BLUR_LEN: (f32, f32) = (0.1, 4.0);

fn no_len() -> f32 {
    0.0
}
pub const MAX_REC_FPS: u32 = 960;
pub const GAP: (u32, u32, u32) = (10, 3, 5);

/// The dead time between two kills that are far apart, its first and last tick. None: they are close together
pub fn dead_time(a: i64, b: i64) -> Option<(i64, i64)> {
    const LEAST: i64 = 3;
    let (from, to) = (a + GAP.1 as i64 * 64, b - GAP.2 as i64 * 64);
    (b - a > GAP.0 as i64 * 64 && to - from >= LEAST * 64).then_some((from, to))
}

pub const TAIL_SECS: (u32, u32, u32) = (2, 12, 4);

impl ClipSettings {
    /// The trail was as long as a frame of the video before its length could be chosen: it stays so for old settings
    fn with_len(mut self) -> Self {
        // the cinematic look is the new light now
        if self.fx.rtx && !self.fx.ultra {
            (self.fx.rtx, self.fx.light) = (false, true);
        }
        if self.blur_len <= 0.0 {
            self.blur_len = (600.0 / self.fps.max(1) as f32).round() / 10.0;
        }
        self.blur_len = self.blur_len.clamp(BLUR_LEN.0, BLUR_LEN.1);
        self
    }
    /// What is left of the trail with the 180° shutter
    pub fn blur_real(&self) -> f32 {
        if self.blur_short { self.blur_len / 2.0 } else { self.blur_len }
    }
    /// How many times more frames are recorded than end up in the video (rec_mult in render.rs)
    pub fn rec_mult(&self) -> u32 {
        let blur = if self.blur { 3.max(self.blur_samples.min(MAX_REC_FPS / self.fps.max(1))) } else { 1 };
        blur.max(if self.fx.slowmo { 3 } else { 1 })
    }
    /// Mbit/s of the video, about. Measured on real renders, 1706x960 at 120 fps with an AMD GPU is 60 to 150
    pub fn mbps(&self, gpu: Option<&str>) -> f64 {
        let r = self.res();
        let mut m = bitrate(r.0).0 as f64 * (self.fps.max(1) as f64 / 60.0).powf(0.7);
        if self.aspect == "4:3" && self.stretch { m *= 4.0 / 3.0; }
        if self.fx.ultra { m *= 1.3; }
        // a long trail wipes the details out
        if self.blur && self.blur_len >= 2.0 { m *= 0.75; }
        // GPUs need more bits for the same picture, and AMD holds the quality no matter how many it takes
        m * match gpu.filter(|_| self.use_gpu) {
            Some("h264_amf") => 2.5,
            Some(_) => 1.5,
            None => 1.0,
        }
    }
    /// Resolution for the aspect ratio: the saved one, or the first match if it belongs to another aspect
    pub fn res(&self) -> (&'static str, &'static str, &'static str, u32, u32) {
        let r = crate::settings::RESOLUTIONS;
        *r.iter().find(|x| x.1 == self.aspect && x.0 == self.res_id).or_else(|| r.iter().find(|x| x.1 == self.aspect)).unwrap_or(&r[1])
    }
}

fn file() -> PathBuf {
    crate::util::data_dir().join("clip.json")
}

pub fn load(video_default: &crate::settings::VideoDefault) -> ClipSettings {
    if let Ok(raw) = fs::read(file()) {
        if let Ok(c) = serde_json::from_slice::<ClipSettings>(&raw) {
            return c.with_len();
        }
    }
    use crate::settings::legacy;
    let mut c = ClipSettings { aspect: video_default.aspect.clone(), res_id: video_default.res_id.clone(), stretch: video_default.stretch, ..ClipSettings::default() };
        // fields cf-clip doesn't have keep their defaults (video format comes from the default video settings)
    if let Some(v) = legacy("cf-clip").and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()) {
        let mut base = serde_json::to_value(&c).unwrap_or_default();
        if let (Some(b), Some(o)) = (base.as_object_mut(), v.as_object()) {
            for (k, val) in o {
                if k == "fx" {
                    if let (Some(bf), Some(of)) = (b.get_mut("fx").and_then(|f| f.as_object_mut()), val.as_object()) {
                        for (fk, fv) in of {
                            bf.insert(fk.clone(), fv.clone());
                        }
                    }
                } else {
                    b.insert(k.clone(), val.clone());
                }
            }
        }
        if let Ok(parsed) = serde_json::from_value(base) {
            c = parsed;
        }
    }
    if let Some(m) = legacy("cf-merge").and_then(|s| serde_json::from_str(&s).ok()) {
        c.merge = m;
    }
    if let Some(g) = legacy("cf-cut-gaps") {
        c.cut_gaps = g != "0";
    }
    if let Some(t) = legacy("cf-tail-secs").and_then(|s| s.parse().ok()).filter(|t| (TAIL_SECS.0..=TAIL_SECS.1).contains(t)) {
        c.tail_secs = t;
    }
    if !BLUR_SAMPLES.contains(&c.blur_samples) {
        c.blur_samples = 3;
    }
    let c = c.with_len();
    let _ = save(&c);
    c
}

pub fn save(c: &ClipSettings) -> Result<(), String> {
    let p = file();
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    let json = serde_json::to_vec_pretty(c).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cinematic_look_becomes_the_new_light() {
        let read = |fx: &str| serde_json::from_str::<ClipSettings>(&format!("{{\"fx\":{fx}}}")).unwrap().with_len().fx;
        let f = read(r#"{"rtx":true}"#);
        assert!(f.light && !f.rtx);
        let f = read(r#"{"rtx":true,"ultra":true}"#);
        assert!(f.rtx && f.ultra && !f.light);
    }

    /// Real videos: Mbit/s from their files next to the guess
    #[test]
    fn the_size_guess_is_near_real_videos() {
        let mut c = ClipSettings { aspect: "4:3".into(), res_id: "1280x960".into(), fps: 120, blur_len: 2.5, ..Default::default() };
        c.fx.ultra = true;
        let near = |got: f64, real: f64| assert!((real / 1.5..real * 1.5).contains(&got), "{got} for {real}");
        near(c.mbps(Some("h264_amf")), 79.0);
        c.blur_len = 1.0;
        near(c.mbps(Some("h264_amf")), 105.0);
    }

    #[test]
    fn old_clip_parses() {
        let raw = r#"{"fx":{"slowmo":false,"hud":"match","killFlash":true,"flashColor":"white"},"voice":"none","fps":240,"blur":true,"blurSamples":12,"aspect":"16:9","resId":"3840x2160","pad":{"before":1.5,"after":2},"useGpu":true}"#;
        let c: ClipSettings = serde_json::from_str(raw).unwrap();
        assert_eq!(c.fps, 240);
        assert_eq!(c.fx.hud, "match");
        assert!(c.fx.kill_flash && c.fx.hide_demo_ui);
        assert_eq!(c.rec_mult(), 4); // 960/240
        assert_eq!(c.res().2, "4K");
        // the trail stays as long as it was: a frame of the video
        assert_eq!((c.blur_len, c.with_len().blur_len), (0.0, 0.3));
        let len = |fps, blur_len| ClipSettings { fps, blur_len, ..Default::default() }.with_len().blur_len;
        assert_eq!((len(60, 0.0), len(120, 0.0), len(120, 2.5), len(60, 9.0)), (1.0, 0.5, 2.5, 4.0));
    }
}
