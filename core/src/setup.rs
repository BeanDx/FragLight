//! First-run checks for the setup wizard: where the game is, whether the highlights folder works,
//! and a short test moment from a demo.
use crate::demo;
use crate::job::Source;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct Scan {
    pub cs2: Option<String>,
    /// Steam itself is installed (to tell "no game" from "no Steam")
    pub steam: bool,
    pub out_ok: bool,
    pub free_gb: Option<f64>,
}

pub fn scan(cs2: &str, out: &str) -> Scan {
    let cs2 = cs2.trim();
    let cs2 = if !cs2.is_empty() && Path::new(cs2).is_file() { Some(cs2.to_string()) } else { crate::steam::find_cs2() };
    let out = out.trim();
    let dir = Path::new(out);
    Scan {
        cs2,
        steam: Path::new(&crate::steam::steam_root()).join("steam.exe").is_file(),
        out_ok: !out.is_empty() && crate::rec::preflight::writable(dir),
        free_gb: crate::system::free_bytes(dir).map(|b| (b as f64 / 1024f64.powi(3) * 10.0).round() / 10.0),
    }
}

const TICK: i64 = 64;

/// 5 seconds around the best kill in the demo: the player's own if they're in it, otherwise anyone's
pub fn test_source(path: &str) -> Result<Source, String> {
    let p = demo::parse(path, 1.5, 2.0).map_err(|e| demo::error_text(path, &e))?;
    let me = crate::steam::steam_ids();
    let with_kill: Vec<&demo::Clip> = p.clips.iter().filter(|c| c.slot.is_some_and(|s| (1..=10).contains(&s)) && !c.kill_ticks.is_empty()).collect();
    let own: Vec<&demo::Clip> = with_kill.iter().copied().filter(|c| me.contains(&c.steamid)).collect();
    let pool = if own.is_empty() { &with_kill } else { &own };
    let Some(best) = pool.iter().max_by_key(|c| (c.score, c.kills)) else {
        return Err(t!("No kills found in this demo, pick another one").into());
    };
    let k = *best.kill_ticks.last().unwrap_or(&best.end);
    let mut c = (*best).clone();
    c.start = (k - 3 * TICK).max(0);
    c.end = k + 2 * TICK;
    c.kill_ticks = vec![k];
    c.raw_ticks.retain(|t| (c.start..=c.end).contains(t));
    c.hs_ticks.retain(|t| *t == k);
    c.shot_ticks.retain(|t| (c.start..=c.end).contains(t));
    Ok(Source {
        demo: p.path.clone(),
        player: c.steamid.clone(),
        slot: c.slot.unwrap_or(1),
        roster: p.roster.clone(),
        hurts: p.hurts.clone(),
        clips: vec![c],
        skins: Default::default(),
    })
}
