// Skin catalog (the open ByMykel/CSGO-API database, ~5 MB) and the skin picks for a demo.
// The catalog is cached in data_dir/skins/catalog.json for a week (offline we use the old one),
// images in data_dir/skins/img. Picks live in skins.json under "demo path|steamid";
// on first access they're imported from cf-skins:<path>|<steamid>.
use crate::skins::{Finish, GlovesPlan, KnifePlan, Plan};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

const CATALOG_URL: &str = "https://raw.githubusercontent.com/ByMykel/CSGO-API/main/public/api/en/skins.json";
const KNIFE_CAT: &str = "sfui_invpanel_filter_melee";
const GLOVES_CAT: &str = "sfui_invpanel_filter_gloves";
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Debug, Clone)]
pub struct Skin {
    pub def: u16,
    pub paint: u32,
    pub name: String,
    /// finish name without the weapon: "Redline"
    pub short: String,
    pub image: String,
    /// rarity color, 0xRRGGBB
    pub color: u32,
    pub min: f32,
    pub max: f32,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub by_weapon: HashMap<u16, Vec<Skin>>,
    pub names: HashMap<u16, String>,
    /// knife models in catalog order
    pub knives: Vec<u16>,
    /// glove models in catalog order
    pub gloves: Vec<u16>,
}

impl Catalog {
    pub fn find(&self, def: u16, paint: u32) -> Option<&Skin> {
        self.by_weapon.get(&def)?.iter().find(|s| s.paint == paint)
    }
    pub fn name(&self, def: u16) -> Option<&str> {
        self.names.get(&def).map(String::as_str)
    }
}

fn dir() -> PathBuf {
    crate::util::data_dir().join("skins")
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap_or(0xb0c3d9)
}

fn parse(raw: &[u8]) -> Result<Catalog, String> {
    let list: Vec<serde_json::Value> = serde_json::from_slice(raw).map_err(|e| t!("skin catalog: {e}", e))?;
    let mut c = Catalog::default();
    for s in &list {
        let Some(def) = s["weapon"]["weapon_id"].as_u64() else { continue };
        let def = def as u16;
        let paint = match &s["paint_index"] {
            serde_json::Value::String(p) => p.parse().unwrap_or(0),
            v => v.as_u64().unwrap_or(0) as u32,
        };
        if paint == 0 {
            continue;
        }
        let name = s["name"].as_str().unwrap_or_default().to_string();
        let short = s["pattern"]["name"].as_str().map(str::to_string).or_else(|| name.split(" | ").nth(1).map(str::to_string)).unwrap_or_else(|| name.clone());
        let skin = Skin {
            def,
            paint,
            short,
            image: s["image"].as_str().unwrap_or_default().to_string(),
            color: hex(s["rarity"]["color"].as_str().unwrap_or("#b0c3d9")),
            min: s["min_float"].as_f64().unwrap_or(0.0) as f32,
            max: s["max_float"].as_f64().unwrap_or(1.0) as f32,
            name,
        };
        c.by_weapon.entry(def).or_default().push(skin);
        if let Some(w) = s["weapon"]["name"].as_str() {
            c.names.insert(def, w.to_string());
        }
        let cat = s["category"]["id"].as_str().unwrap_or_default();
        if cat == KNIFE_CAT && !c.knives.contains(&def) {
            c.knives.push(def);
        }
        if cat == GLOVES_CAT && !c.gloves.contains(&def) {
            c.gloves.push(def);
        }
    }
    Ok(c)
}

/// Fresh cache, otherwise download; offline falls back to the old cache
pub fn load() -> Result<Catalog, String> {
    let f = dir().join("catalog.json");
    let fresh = fs::metadata(&f).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age < MAX_AGE);
    if fresh {
        if let Ok(c) = fs::read(&f).map_err(|e| e.to_string()).and_then(|r| parse(&r)) {
            return Ok(c);
        }
    }
    match download() {
        Ok(raw) => {
            let c = parse(&raw)?;
            store(&raw);
            Ok(c)
        }
        Err(e) => fs::read(&f).map_err(|_| e).and_then(|r| parse(&r)),
    }
}

fn download() -> Result<Vec<u8>, String> {
    ureq::get(CATALOG_URL)
        .header("User-Agent", "clipforge")
        .call()
        .map_err(|e| t!("skin catalog: {e}", e))
        .and_then(|mut r| r.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| t!("skin catalog: {e}", e)))
}

fn store(raw: &[u8]) {
    let f = dir().join("catalog.json");
    let _ = fs::create_dir_all(dir());
    let tmp = f.with_extension("json.tmp");
    if fs::write(&tmp, raw).is_ok() {
        let _ = fs::rename(&tmp, &f);
    }
}

/// Download the catalog right now, whatever the cache age (after a CS2 update with new skins).
/// The old cache stays if the download or the parse fails.
pub fn refresh() -> Result<(), String> {
    let raw = download()?;
    parse(&raw)?;
    store(&raw);
    Ok(())
}

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Skin image from cache or download; None if that failed
pub fn image(url: &str) -> Option<PathBuf> {
    if url.is_empty() {
        return None;
    }
    let p = dir().join("img").join(format!("{:016x}.png", fnv(url)));
    if p.exists() {
        return Some(p);
    }
    let bytes = crate::steam_web::image_bytes(url)?;
    let _ = fs::create_dir_all(p.parent()?);
    let tmp = p.with_extension("tmp");
    fs::write(&tmp, bytes).ok()?;
    fs::rename(&tmp, &p).ok()?;
    Some(p)
}

// ---------- skin picks ----------

/// A picked skin (unknown fields are ignored)
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Chosen {
    pub def: u16,
    pub paint: u32,
    pub seed: u32,
    pub wear: f32,
}

impl Chosen {
    fn finish(&self) -> Finish {
        Finish { paint: self.paint, seed: self.seed, wear: self.wear }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Choice {
    /// key is the weapon index as a string
    pub weapons: BTreeMap<String, Chosen>,
    pub knife: Option<Chosen>,
    pub gloves: Option<Chosen>,
    /// what CS:GO shows for skins it doesn't have, by csgo::looks::key
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub csgo: BTreeMap<String, Chosen>,
}

impl Choice {
    pub fn is_empty(&self) -> bool {
        self.weapons.is_empty() && self.knife.is_none() && self.gloves.is_none()
    }
    pub fn count(&self) -> usize {
        self.weapons.len() + self.knife.is_some() as usize + self.gloves.is_some() as usize
    }
    /// Plan for rewriting the demo
    pub fn plan(&self) -> Plan {
        Plan {
            weapons: self.weapons.iter().map(|(d, c)| (d.clone(), c.finish())).collect(),
            knife: self.knife.map(|k| KnifePlan { def: k.def, finish: Some(k.finish()) }),
            gloves: self.gloves.map(|g| GlovesPlan { def: g.def, finish: g.finish() }),
        }
    }
}

fn choices_file() -> PathBuf {
    crate::util::data_dir().join("skins.json")
}

fn all_choices() -> HashMap<String, Choice> {
    fs::read(choices_file()).ok().and_then(|r| serde_json::from_slice(&r).ok()).unwrap_or_default()
}

pub fn choice(path: &str, steamid: &str) -> Choice {
    let key = format!("{path}|{steamid}");
    let mut all = all_choices();
    if let Some(c) = all.get(&key) {
        return c.clone();
    }
    let legacy = crate::settings::legacy(&format!("cf-skins:{key}")).and_then(|s| serde_json::from_str::<Choice>(&s).ok()).unwrap_or_default();
    if !legacy.is_empty() {
        all.insert(key, legacy.clone());
        let _ = write(&all);
    }
    legacy
}

pub fn save_choice(path: &str, steamid: &str, c: &Choice) -> Result<(), String> {
    let mut all = all_choices();
    let key = format!("{path}|{steamid}");
    if c.is_empty() && c.csgo.is_empty() {
        all.remove(&key);
    } else {
        all.insert(key, c.clone());
    }
    write(&all)
}

fn write(all: &HashMap<String, Choice>) -> Result<(), String> {
    let p = choices_file();
    let json = serde_json::to_vec_pretty(all).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

/// Wear name by float
pub fn wear_name(w: f32) -> &'static str {
    match w {
        w if w < 0.07 => "Factory New",
        w if w < 0.15 => "Minimal Wear",
        w if w < 0.38 => "Field-Tested",
        w if w < 0.45 => "Well-Worn",
        _ => "Battle-Scarred",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_choice_parses() {
        let raw = r##"{"weapons":{"7":{"def":7,"paint":282,"name":"AK-47 | Redline","short":"Redline","image":"x","color":"#d32ce6","min":0.1,"max":0.7,"seed":12,"wear":0.15}},"knife":null,"gloves":null}"##;
        let c: Choice = serde_json::from_str(raw).unwrap();
        assert_eq!(c.weapons["7"].paint, 282);
        assert_eq!(c.plan().weapons["7"].seed, 12);
        assert_eq!(c.count(), 1);
    }
}
