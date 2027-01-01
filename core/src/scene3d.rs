// 3D preview of a moment: the map from the installed CS2 and players from the demo.
// Source 2 Viewer (s2v.rs) exports the map to glb, scripts/slim-map.cjs shrinks it to positions, normals and
// vertex colors: map.bin in %LOCALAPPDATA%\clipforge\maps3d\<map>.
// Players, shots, kills and grenades of the segment come from scripts/scene.cjs.
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::s2v::{BUSY, S2V_VERSION, csgo_dir, ensure_cli};

/// map compression version (scripts/slim-map.cjs): when it changes, exported maps get rebuilt
const SLIM_VERSION: u32 = 5;

fn base() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("clipforge")
}

fn safe_map(map: &str) -> Result<String, String> {
    let m = map.trim().to_ascii_lowercase();
    // names from the demo can have a path (workshop/123/de_x), take the last part
    let m = m.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    if m.is_empty() || !m.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(t!("unknown map \"{map}\"", map));
    }
    Ok(m)
}

fn find_glb(dir: &Path) -> Option<PathBuf> {
    for e in fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = find_glb(&p) {
                return Some(f);
            }
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("glb")) && !p.file_stem().is_some_and(|s| s.to_string_lossy().ends_with("_physics")) {
            return Some(p);
        }
    }
    None
}

/// Path to the compressed map (exported on first open and after the map updates in the game).
/// stage reports what's happening, for the window caption
pub fn map_file(cs2: &str, map: &str, stage: &dyn Fn(&str)) -> Result<PathBuf, String> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let map = safe_map(map)?;
    let csgo = csgo_dir(cs2).ok_or(t!("CS2 folder not found - set cs2.exe in settings"))?;
    let vpk = csgo.join("maps").join(format!("{map}.vpk"));
    let meta = fs::metadata(&vpk).map_err(|_| t!("map {map} is not in your CS2 install (workshop and old maps are not supported)", map))?;
    let stamp = format!("{S2V_VERSION}|{SLIM_VERSION}|{}|{:?}", meta.len(), meta.modified().ok());
    let out = base().join("maps3d").join(&map);
    let bin = out.join("map.bin");
    let stamp_file = out.join("stamp.txt");
    if bin.is_file() && fs::read_to_string(&stamp_file).ok().as_deref() == Some(stamp.as_str()) {
        return Ok(bin);
    }
    stage(t!("Downloading Source 2 Viewer (one time)..."));
    let exe = ensure_cli()?;
    stage(t!("Exporting the map from CS2 (one time)..."));
    let _ = fs::remove_dir_all(&out);
    // the output folder has to exist beforehand, otherwise the CLI treats -o as a file name
    let raw = out.join("raw");
    fs::create_dir_all(&raw).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&exe);
    cmd.arg("-i").arg(&vpk).arg("-f").arg(format!("maps/{map}/world.vwrld_c")).arg("-o").arg(&raw)
    // with materials: slim-map.cjs takes vertex colors from the textures, the PNGs are deleted along with raw
        .args(["--gltf_export_format", "glb", "--gltf_export_materials", "-d"]);
    crate::util::no_window(&mut cmd);
    let res = cmd.output().map_err(|e| t!("could not start Source 2 Viewer: {e}", e))?;
    let Some(glb) = find_glb(&raw) else {
        let err = String::from_utf8_lossy(&res.stderr);
        let tail: String = err.lines().rev().take(3).collect::<Vec<_>>().join(" / ");
        let _ = fs::remove_dir_all(&raw);
        return Err(t!("could not export map {map}: {err}", map, err = if tail.is_empty() { t!("no file").into() } else { tail }));
    };
    // glb is hundreds of MB, shrink it to positions and normals and don't keep the glb
    stage(t!("Preparing the map for preview (one time)..."));
    let slim = crate::node::run("slim-map.cjs", &[&glb.to_string_lossy(), &bin.to_string_lossy()]);
    let _ = fs::remove_dir_all(&raw);
    slim.map_err(|e| t!("could not prepare map {map}: {e}", map, e))?;
    let _ = fs::write(&stamp_file, &stamp);
    Ok(bin)
}

/// The sun of the map, from its entities
pub fn sun(cs2: &str, map: &str) -> Result<clipforge_light::Sun, String> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let map = safe_map(map)?;
    let csgo = csgo_dir(cs2).ok_or(t!("CS2 folder not found - set cs2.exe in settings"))?;
    let mut cmd = Command::new(ensure_cli()?);
    cmd.arg("-i").arg(csgo.join("maps").join(format!("{map}.vpk"))).arg("-f").arg(format!("maps/{map}/entities/default_ents.vents_c")).args(["-b", "DATA"]);
    crate::util::no_window(&mut cmd);
    let out = cmd.output().map_err(|e| t!("could not start Source 2 Viewer: {e}", e))?;
    find_sun(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| "no light_environment".into())
}

/// Entities come as text, one value a line; the one of the sun is light_environment
fn find_sun(text: &str) -> Option<clipforge_light::Sun> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let at = lines.iter().position(|l| *l == "classname = \"light_environment\"")?;
    // values of one entity are together between two brackets
    let from = lines[..at].iter().rposition(|l| *l == "{")?;
    let till = at + lines[at..].iter().position(|l| l.starts_with('}'))?;
    let nums = |key: &str| -> Option<Vec<f32>> {
        let v = lines[from..till].iter().find_map(|l| l.strip_prefix(key)?.trim_start().strip_prefix('='))?;
        Some(v.split(|c: char| !(c.is_ascii_digit() || ".-eE".contains(c))).filter_map(|x| x.parse().ok()).collect())
    };
    let (angles, color) = (nums("angles")?, nums("color")?);
    let off = lines[from..till].contains(&"enabled = false") || nums("brightness").and_then(|b| b.first().copied()).is_some_and(|b| b < 0.2);
    Some(clipforge_light::Sun { pitch: *angles.first()?, yaw: *angles.get(1)?, color: color.first_chunk().copied()?, shines: !off })
}

/// Map geometry in Source coordinates (inches, z up), all meshes merged into one
pub struct MapMesh {
    /// 16 bytes per vertex: position f32×3, normal i8×4 (normalized), color u8×4 (linear RGB, 4th byte 0)
    pub verts: Vec<u8>,
    pub idx: Vec<u32>,
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl std::fmt::Debug for MapMesh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MapMesh({} verts, {} indices)", self.verts.len() / 20, self.idx.len())
    }
}

/// map.bin: "S3D2" (or the old colorless "S3D1"), uint32 verts, uint32 indices, uint32 0;
/// float32[3V] positions; int8[4V] normals; uint8[4V] colors; uint32[I] indices
pub fn load_map(path: &Path) -> Result<MapMesh, String> {
    let b = fs::read(path).map_err(|e| t!("couldn't read the map: {e}", e))?;
    if b.len() < 16 {
        return Err(t!("the map file is damaged").into());
    }
    let magic = &b[0..4];
    if magic != b"S3D1" && magic != b"S3D2" {
        return Err(t!("unknown map format").into());
    }
    let u = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize;
    let (v, i) = (u(4), u(8));
    let has_col = magic == b"S3D2";
    let need = 16 + v * 12 + v * 4 + if has_col { v * 4 } else { 0 } + i * 4;
    if b.len() < need {
        return Err(t!("the map file is truncated").into());
    }
    let pos = &b[16..16 + v * 12];
    let nrm = &b[16 + v * 12..16 + v * 16];
    let col = has_col.then(|| &b[16 + v * 16..16 + v * 20]);
    let io = 16 + v * 16 + if has_col { v * 4 } else { 0 };
    let mut verts = Vec::with_capacity(v * 20);
    let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
    for k in 0..v {
        let p = &pos[k * 12..k * 12 + 12];
        for a in 0..3 {
            let f = f32::from_le_bytes([p[a * 4], p[a * 4 + 1], p[a * 4 + 2], p[a * 4 + 3]]);
            min[a] = min[a].min(f);
            max[a] = max[a].max(f);
        }
        verts.extend_from_slice(p);
        verts.extend_from_slice(&nrm[k * 4..k * 4 + 4]);
        match col {
            Some(c) => verts.extend_from_slice(&[c[k * 4], c[k * 4 + 1], c[k * 4 + 2], 0]),
        // no color: a light mockup color (0xc9bea9 in linear)
            None => verts.extend_from_slice(&[148, 132, 99, 0]),
        }
    }
    let idx = b[io..io + i * 4].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    Ok(MapMesh { verts, idx, min, max })
}

/// A player over the segment: f[i] is the state at tick start + i·step:
/// [x, y, z, pitch, yaw, alive, duck, hp] (None when the player isn't there on that tick)
#[derive(Debug, Clone, Deserialize)]
pub struct Player {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub team: i64,
    pub f: Vec<Option<Vec<Option<f64>>>>,
    /// weapon in hand: [frame, name] at each change
    #[serde(default)]
    pub w: Vec<(i64, String)>,
    /// scope: [frame, 0|1|2] at each change
    #[serde(default)]
    pub z: Vec<(i64, i64)>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Kill {
    pub tick: i64,
    pub a: Option<String>,
    pub an: String,
    pub at: Option<i64>,
    pub v: String,
    pub vn: String,
    pub vt: Option<i64>,
    pub w: String,
    pub hs: bool,
    pub wb: bool,
    pub smoke: bool,
    pub blind: bool,
    pub noscope: bool,
    pub air: bool,
    /// assister, and whether it was a flash assist
    #[serde(rename = "as")]
    pub assister: Option<String>,
    pub asn: String,
    pub flash: bool,
}

/// Grenade burst: smoke|fire|flash|he from tick t to e
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Blast {
    pub k: String,
    pub t: i64,
    pub e: i64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// Output of scripts/scene.cjs
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Data {
    pub step: i64,
    pub start: i64,
    pub offset: f64,
    pub players: Vec<Player>,
    /// weapon in the clip player's hands: [frame, name] at each change
    pub weapons: Vec<(i64, String)>,
    pub kills: Vec<Kill>,
    /// shots: [tick, steamid]
    pub shots: Vec<(i64, String)>,
    /// clip player's scope: [frame, 0|1|2]
    pub zoom: Vec<(i64, i64)>,
    pub nades: Vec<Blast>,
}

pub fn players(demo: &str, start: i64, end: i64, steamid: &str) -> Result<Data, String> {
    let out = crate::node::run("scene.cjs", &[demo, &start.to_string(), &end.to_string(), steamid])?;
    serde_json::from_str(&out).map_err(|e| t!("couldn't read the players: {e}", e))
}

/// Grenade flight: type and points [tick, x, y, z]
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Flight {
    pub k: String,
    pub p: Vec<(i64, f64, f64, f64)>,
}

/// Grenade flights over the segment, separately: it reads the whole demo and is slow
pub fn grenades(demo: &str, start: i64, end: i64) -> Result<Vec<Flight>, String> {
    let out = crate::node::run("scene.cjs", &["--grenades", demo, &start.to_string(), &end.to_string()])?;
    let v: Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
    serde_json::from_value(v["nades"].clone()).map_err(|e| e.to_string())
}

/// Weapon model by its demo name (active_weapon_name in demoparser2): pak01 path without "weapons/models/" and ".vmdl_c"
pub fn weapon_model(name: &str) -> Option<String> {
    const M: &[(&str, &str)] = &[
        ("AK-47", "ak47/weapon_rif_ak47"), ("M4A4", "m4a4/weapon_rif_m4a4"), ("M4A1-S", "m4a1_silencer/weapon_rif_m4a1_silencer"),
        ("AUG", "aug/weapon_rif_aug"), ("SG 553", "sg556/weapon_rif_sg556"), ("FAMAS", "famas/weapon_rif_famas"), ("Galil AR", "galilar/weapon_rif_galilar"),
        ("AWP", "awp/weapon_snip_awp"), ("SSG 08", "ssg08/weapon_snip_ssg08"), ("SCAR-20", "scar20/weapon_snip_scar20"), ("G3SG1", "g3sg1/weapon_snip_g3sg1"),
        ("MAC-10", "mac10/weapon_smg_mac10"), ("MP9", "mp9/weapon_smg_mp9"), ("MP7", "mp7/weapon_smg_mp7"), ("MP5-SD", "mp5sd/weapon_smg_mp5sd"),
        ("UMP-45", "ump45/weapon_smg_ump45"), ("P90", "p90/weapon_smg_p90"), ("PP-Bizon", "bizon/weapon_smg_bizon"),
        ("Nova", "nova/weapon_shot_nova"), ("XM1014", "xm1014/weapon_shot_xm1014"), ("Sawed-Off", "sawedoff/weapon_shot_sawedoff"), ("MAG-7", "mag7/weapon_shot_mag7"),
        ("M249", "m249/weapon_mach_m249"), ("Negev", "negev/weapon_mach_negev"),
        ("Glock-18", "glock18/weapon_pist_glock18"), ("USP-S", "usp_silencer/weapon_pist_usp_silencer"), ("P2000", "hkp2000/weapon_pist_hkp2000"),
        ("P250", "p250/weapon_pist_p250"), ("Five-SeveN", "fiveseven/weapon_pist_fiveseven"), ("Tec-9", "tec9/weapon_pist_tec9"),
        ("CZ75-Auto", "cz75a/weapon_pist_cz75a"), ("Desert Eagle", "deagle/weapon_pist_deagle"), ("R8 Revolver", "revolver/weapon_pist_revolver"),
        ("Dual Berettas", "elite/weapon_pist_elite"), ("Zeus x27", "taser/weapon_pist_taser"),
        ("Flashbang", "grenade/flashbang/weapon_flashbang"), ("High Explosive Grenade", "grenade/hegrenade/weapon_hegrenade"),
        ("Smoke Grenade", "grenade/smokegrenade/weapon_smokegrenade"), ("Molotov", "grenade/molotov/weapon_molotov"),
        ("Incendiary Grenade", "grenade/incendiary/weapon_incendiarygrenade"), ("Decoy Grenade", "grenade/decoy/weapon_decoy"),
        ("C4 Explosive", "c4/weapon_c4"), ("C4", "c4/weapon_c4"),
        ("knife", "knife/knife_default_ct/weapon_knife_default_ct"), ("knife_t", "knife/knife_default_t/weapon_knife_default_t"),
        ("Bayonet", "knife/knife_bayonet/weapon_knife_bayonet"), ("Bowie Knife", "knife/knife_bowie/weapon_knife_bowie"),
        ("Butterfly Knife", "knife/knife_butterfly/weapon_knife_butterfly"), ("Survival Knife", "knife/knife_canis/weapon_knife_canis"),
        ("Paracord Knife", "knife/knife_cord/weapon_knife_cord"), ("Classic Knife", "knife/knife_css/weapon_knife_css"),
        ("Falchion Knife", "knife/knife_falchion/weapon_knife_falchion"), ("Flip Knife", "knife/knife_flip/weapon_knife_flip"),
        ("Gut Knife", "knife/knife_gut/weapon_knife_gut"), ("Karambit", "knife/knife_karambit/weapon_knife_karambit"),
        ("Kukri Knife", "knife/knife_kukri/weapon_knife_kukri"), ("M9 Bayonet", "knife/knife_m9/weapon_knife_m9"),
        ("Navaja Knife", "knife/knife_navaja/weapon_knife_navaja"), ("Nomad Knife", "knife/knife_outdoor/weapon_knife_outdoor"),
        ("Shadow Daggers", "knife/knife_push/weapon_knife_push"), ("Skeleton Knife", "knife/knife_skeleton/weapon_knife_skeleton"),
        ("Stiletto Knife", "knife/knife_stiletto/weapon_knife_stiletto"), ("Huntsman Knife", "knife/knife_tactical/weapon_knife_tactical"),
        ("Talon Knife", "knife/knife_talon/weapon_knife_talon"), ("Ursus Knife", "knife/knife_ursus/weapon_knife_ursus"),
    ];
    M.iter().find(|(n, _)| *n == name).map(|(_, m)| m.to_string())
}

pub fn is_knife(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["knife", "bayonet", "karambit", "daggers"].iter().any(|k| n.contains(k))
}

pub fn is_grenade(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["grenade", "flashbang", "molotov", "decoy"].iter().any(|k| n.contains(k))
}

/// Grenade model for the flight, by scene.cjs type
pub fn grenade_name(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "smoke" => "Smoke Grenade",
        "fire" => "Molotov",
        "flash" => "Flashbang",
        "he" => "High Explosive Grenade",
        "decoy" => "Decoy Grenade",
        _ => return None,
    })
}

/// Weapon model glb with textures next to it, exported from the installed CS2's pak01 once
pub fn weapon_file(cs2: &str, name: &str) -> Result<PathBuf, String> {
    let rel = weapon_model(name).ok_or_else(|| t!("no model for {name}", name))?;
    let model = format!("weapons/models/{rel}.vmdl_c");
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let csgo = csgo_dir(cs2).ok_or(t!("CS2 folder not found - set cs2.exe in settings"))?;
    let pak = csgo.join("pak01_dir.vpk");
    let meta = fs::metadata(&pak).map_err(|_| t!("pak01_dir.vpk not found in the CS2 folder").to_string())?;
    let stamp = format!("{S2V_VERSION}|{}|{:?}", meta.len(), meta.modified().ok());
    let file = rel.rsplit('/').next().unwrap_or("").to_string();
    let out = base().join("weapons3d").join(&file);
    let stamp_file = out.join("stamp.txt");
    if let Some(g) = find_glb(&out)
        && fs::read_to_string(&stamp_file).ok().as_deref() == Some(stamp.as_str())
    {
        return Ok(g);
    }
    let exe = ensure_cli()?;
    // some models have a lighter body_legacy part; without it take the whole model
    for legacy in [true, false] {
        let _ = fs::remove_dir_all(&out);
        fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&exe);
        cmd.arg("-i").arg(&pak).arg("-f").arg(&model).arg("-o").arg(&out)
            .args(["--gltf_export_format", "glb", "--gltf_export_materials", "--gltf_textures_adapt", "-d"]);
        if legacy {
            cmd.args(["--gltf_mesh_list", "body_legacy"]);
        }
        crate::util::no_window(&mut cmd);
    cmd.output().map_err(|e| t!("could not start Source 2 Viewer: {e}", e))?;
    // without the right part the CLI writes an empty glb of a couple of KB
        if let Some(g) = find_glb(&out)
            && fs::metadata(&g).map(|m| m.len() > 20_000).unwrap_or(false)
        {
            let _ = fs::write(&stamp_file, &stamp);
            return Ok(g);
        }
    }
    let _ = fs::remove_dir_all(&out);
    Err(t!("could not export model {file}", file))
}

/// Killfeed icons from the game: the folder with panorama/images/icons/equipment/*.svg and
/// panorama/images/hud/deathnotice/*.svg (exported from pak01 once, then cached)
pub fn icons_dir(cs2: &str) -> Result<PathBuf, String> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let csgo = csgo_dir(cs2).ok_or(t!("CS2 folder not found - set cs2.exe in settings"))?;
    let pak = csgo.join("pak01_dir.vpk");
    let meta = fs::metadata(&pak).map_err(|_| t!("pak01_dir.vpk not found in the CS2 folder").to_string())?;
    let stamp = format!("{S2V_VERSION}|{}|{:?}", meta.len(), meta.modified().ok());
    let out = base().join("icons3d");
    let stamp_file = out.join("stamp.txt");
    let probe = out.join("panorama").join("images").join("icons").join("equipment");
    if probe.is_dir() && fs::read_to_string(&stamp_file).ok().as_deref() == Some(stamp.as_str()) {
        return Ok(out);
    }
    let exe = ensure_cli()?;
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&exe);
    cmd.arg("-i").arg(&pak).args(["-f", "panorama/images/icons/equipment/,panorama/images/hud/deathnotice/", "-e", "vsvg_c", "-d"]).arg("-o").arg(&out);
    crate::util::no_window(&mut cmd);
    cmd.output().map_err(|e| t!("could not start Source 2 Viewer: {e}", e))?;
    if !probe.is_dir() {
        return Err(t!("could not export killfeed icons").into());
    }
    let _ = fs::write(&stamp_file, &stamp);
    Ok(out)
}

/// Team player model (2 = T, 3 = CT): the default agent from pak01 with skeleton and idle, run and
/// crouch animations. Exported once to %LOCALAPPDATA%\clipforge\agents3d
pub fn agent_file(cs2: &str, team: i64) -> Result<PathBuf, String> {
    let (name, model) = if team == 2 { ("tm_phoenix", "agents/models/tm_phoenix/tm_phoenix.vmdl_c") } else { ("ctm_sas", "agents/models/ctm_sas/ctm_sas.vmdl_c") };
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let csgo = csgo_dir(cs2).ok_or(t!("CS2 folder not found - set cs2.exe in settings"))?;
    let pak = csgo.join("pak01_dir.vpk");
    let meta = fs::metadata(&pak).map_err(|_| t!("pak01_dir.vpk not found in the CS2 folder").to_string())?;
    let stamp = format!("{S2V_VERSION}|{}|{:?}", meta.len(), meta.modified().ok());
    let out = base().join("agents3d").join(name);
    let stamp_file = out.join("stamp.txt");
    if let Some(g) = find_glb(&out)
        && fs::read_to_string(&stamp_file).ok().as_deref() == Some(stamp.as_str())
    {
        return Ok(g);
    }
    let exe = ensure_cli()?;
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&exe);
    cmd.arg("-i").arg(&pak).arg("-f").arg(model).arg("-o").arg(&out).args([
        "--gltf_export_format",
        "glb",
        "--gltf_export_materials",
        "--gltf_textures_adapt",
        "--gltf_export_animations",
        "--gltf_animation_list",
        "idle_rifle,run_n_rifle,idle_crouch_rifle,crouch_n_rifle",
        "--gltf_mesh_list",
        "thirdperson_body,thirdperson_default_gloves",
        "-d",
    ]);
    crate::util::no_window(&mut cmd);
    cmd.output().map_err(|e| t!("could not start Source 2 Viewer: {e}", e))?;
    match find_glb(&out) {
        Some(g) if fs::metadata(&g).map(|m| m.len() > 100_000).unwrap_or(false) => {
            let _ = fs::write(&stamp_file, &stamp);
            Ok(g)
        }
        _ => {
            let _ = fs::remove_dir_all(&out);
    Err(t!("couldn't export player model {name}", name))
        }
    }
}

/// A round of the match for the whole-match 3D view
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Round {
    pub n: u32,
    /// from the end of the previous round (so the buy is visible)
    pub start: i64,
    /// end of freeze time
    pub live: i64,
    pub end: i64,
    /// 2 = T, 3 = CT, None if unclear
    pub winner: Option<i64>,
}

/// Score and table snapshot: p[steamid] = [team, kills, deaths, assists, damage, money, nick]
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Snap {
    pub tick: i64,
    pub score: HashMap<String, i64>,
    pub names: HashMap<String, String>,
    pub p: HashMap<String, (i64, i64, i64, i64, i64, i64, String)>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MatchInfo {
    pub rounds: Vec<Round>,
    /// at live of every round, and the last one at match end
    pub snaps: Vec<Snap>,
}

pub fn match_info(demo: &str) -> Result<MatchInfo, String> {
    let out = crate::node::run("scene.cjs", &["--match", demo])?;
    serde_json::from_str(&out).map_err(|e| t!("couldn't read the rounds: {e}", e))
}

/// Weapon shot sound (name as in the demo): (near, far), paths inside sounds/weapons
pub fn shot_sound(name: &str) -> (&'static str, &'static str) {
    match name {
        "AK-47" => ("ak47/ak47_01", "ak47/ak47_distant"),
        "M4A4" => ("m4a1/m4a1_01", "m4a1/m4a1_distant_01"),
        "M4A1-S" => ("m4a1/m4a1_silencer_01", "m4a1/m4a1_silencer_01"),
        "AWP" => ("awp/awp_01", "awp/awp_distant"),
        "Desert Eagle" => ("deagle/deagle_01", "deagle/deagle-1-distant"),
        "USP-S" => ("usp/usp_01", "usp/usp_01"),
        "Glock-18" => ("glock18/glock_01", "glock18/glock18-1-distant"),
        "P2000" => ("hkp2000/hkp2000_01", "hkp2000/hkp2000-1-distant"),
        "FAMAS" => ("famas/famas_01", "famas/famas_distant_01"),
        "Galil AR" => ("galilar/galil_01", "galilar/galil_distant"),
        "SSG 08" => ("ssg08/ssg08_01", "ssg08/ssg08_distant"),
        "AUG" => ("aug/aug_01", "aug/aug_distant"),
        "SG 553" => ("sg556/sg556_01", "sg556/sg556_distant"),
        "MP9" => ("mp9/mp9_01", "mp9/mp9-1-distant"),
        "MAC-10" => ("mac10/mac10_01", "mac10/mac10-1-distant"),
        "MP7" => ("mp7/mp7_01", "mp7/mp7-1-distant"),
        "MP5-SD" => ("mp5/mp5_01", "mp5/mp5_01"),
        "UMP-45" => ("ump45/ump45_02", "ump45/ump45-1-distant"),
        "P90" => ("p90/p90_01", "p90/p90-1-distant"),
        "PP-Bizon" => ("bizon/bizon_01", "bizon/bizon-1-distant"),
        "P250" => ("p250/p250_01", "p250/p250_distant_01"),
        "Five-SeveN" => ("fiveseven/fiveseven_01", "fiveseven/fiveseven-1-distant"),
        "Tec-9" => ("tec9/tec9_02", "tec9/tec9_distant_01"),
        "CZ75-Auto" => ("cz75a/cz75_01", "cz75a/cz75a-1-distant"),
        "Dual Berettas" => ("elite/elites_01", "elite/elite-1-distant"),
        "R8 Revolver" => ("revolver/revolver-1_01", "revolver/revolver-1_distant"),
        "Nova" => ("nova/nova-1", "nova/nova-1-distant"),
        "XM1014" => ("xm1014/xm1014-1", "xm1014/xm1014-1"),
        "MAG-7" => ("mag7/mag7_01", "mag7/mag7_distant_01"),
        "Sawed-Off" => ("sawedoff/sawedoff-1", "sawedoff/sawedoff-1-distant"),
        "Negev" => ("negev/negev_01", "negev/negev-1-distant"),
        "M249" => ("m249/m249_01", "m249/m249-1-distant"),
        "SCAR-20" => ("scar20/scar20_01", "scar20/scar20_distant_01"),
        "G3SG1" => ("g3sg1/g3sg1_01", "g3sg1/g3sg1_distant_01"),
        _ => ("ak47/ak47_01", "ak47/ak47_distant"),
    }
}

/// Footsteps (we don't know the surface underfoot, so the map's main one): paths inside sounds
pub fn step_sounds(map: &str) -> Vec<String> {
    let (base, from) = match map {
        "de_dust2" => ("sand", 1),
        "de_mirage" => ("tile", 1),
        _ => ("concrete_ct", 1),
    };
    (from..from + 6).map(|i| format!("player/footsteps/{base}_{i:02}")).collect()
}

/// All 3D preview sounds: key → .vsnd_c path in pak01
fn sound_keys() -> Vec<(String, String)> {
    let names = [
        "AK-47", "M4A4", "M4A1-S", "AWP", "Desert Eagle", "USP-S", "Glock-18", "P2000", "FAMAS", "Galil AR", "SSG 08", "AUG", "SG 553", "MP9", "MAC-10", "MP7", "MP5-SD", "UMP-45",
        "P90", "PP-Bizon", "P250", "Five-SeveN", "Tec-9", "CZ75-Auto", "Dual Berettas", "R8 Revolver", "Nova", "XM1014", "MAG-7", "Sawed-Off", "Negev", "M249", "SCAR-20", "G3SG1",
    ];
    let mut out: Vec<(String, String)> = vec![];
    for n in names {
        let (a, b) = shot_sound(n);
        for k in [a, b] {
            out.push((k.to_string(), format!("sounds/weapons/{k}.vsnd_c")));
        }
    }
    for m in ["de_dust2", "de_mirage", ""] {
        for k in step_sounds(m) {
            out.push((k.clone(), format!("sounds/{k}.vsnd_c")));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Shot and footstep sounds from the installed CS2 (exported once): key → file (wav or mp3)
pub fn sounds(cs2: &str) -> Result<Vec<(String, PathBuf)>, String> {
    let keys = sound_keys();
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let csgo = csgo_dir(cs2).ok_or(t!("CS2 folder not found"))?;
    let pak = csgo.join("pak01_dir.vpk");
    let meta = fs::metadata(&pak).map_err(|_| t!("pak01_dir.vpk not found").to_string())?;
    let stamp = format!("{S2V_VERSION}|{}|{:?}|{}", meta.len(), meta.modified().ok(), keys.len());
    let out = base().join("sounds3d");
    let stamp_file = out.join("stamp.txt");
    let find = |out: &Path| -> Vec<(String, PathBuf)> {
        keys.iter()
            .filter_map(|(k, rel)| {
                let stem = out.join(rel.trim_end_matches(".vsnd_c"));
                ["wav", "mp3"].iter().map(|e| stem.with_extension(e)).find(|p| p.is_file()).map(|p| (k.clone(), p))
            })
            .collect()
    };
    if fs::read_to_string(&stamp_file).ok().as_deref() == Some(stamp.as_str()) {
        return Ok(find(&out));
    }
    let exe = ensure_cli()?;
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let list = keys.iter().map(|(_, r)| r.as_str()).collect::<Vec<_>>().join(",");
    let mut cmd = Command::new(&exe);
    cmd.arg("-i").arg(&pak).arg("-f").arg(&list).arg("-d").arg("-o").arg(&out);
    crate::util::no_window(&mut cmd);
    cmd.output().map_err(|e| t!("could not start Source 2 Viewer: {e}", e))?;
    let got = find(&out);
    if got.is_empty() {
        let _ = fs::remove_dir_all(&out);
        return Err(t!("couldn't export sounds from CS2").into());
    }
    let _ = fs::write(&stamp_file, &stamp);
    Ok(got)
}

#[cfg(test)]
mod sun_tests {
    use super::*;

    #[test]
    fn the_sun_is_read_from_the_entities() {
        let text = "[\n{\nvalues = {\nangles = [ 1.0, 2.0, 0.0 ]\nclassname = \"prop\"\n}\n},\n{\nvalues = \n{\nenabled = true\ncolor = [ 255, 222, 189 ]\nbrightness = 2.5\nclassname = \"light_environment\"\nangles = [ 50.0, 43.0, 0.0 ]\n}\n}\n]";
        let s = find_sun(text).unwrap();
        assert_eq!((s.pitch, s.yaw, s.color, s.shines), (50.0, 43.0, [255.0, 222.0, 189.0], true));
        assert!(!find_sun(&text.replace("brightness = 2.5", "brightness = 0.0")).unwrap().shines);
        assert!(find_sun("nothing").is_none());
    }

    /// LIGHT_DEMO=<demo> LIGHT_CS2=<cs2.exe> LIGHT_MAPS="de_x de_y": what the light needs from the game, for real
    #[test]
    #[ignore]
    fn the_scene_of_a_demo() {
        let (demo, cs2) = (std::env::var("LIGHT_DEMO").unwrap(), std::env::var("LIGHT_CS2").unwrap());
        for map in std::env::var("LIGHT_MAPS").unwrap_or_default().split_whitespace() {
            println!("{map}: {:?}", sun(&cs2, map));
        }
        let t = std::time::Instant::now();
        let s = crate::rec::light::scene(&cs2, &demo, &|s| println!("{s}")).unwrap();
        println!("{} {:?} {:?}, {} events, {:.1} s", s.name, s.map, s.sun, s.events.len(), t.elapsed().as_secs_f64());
        clipforge_light::Map::open(&s.map).unwrap();
    }
}
