// Skins of the clip, the same ones in both games: CS2 plays a repainted copy of the demo, CS:GO gets them in
// loadout.txt. CS:GO lacks what came out later, there something similar takes its place.
use crate::skincat::{Choice, Chosen};
use crate::skins::{Finish, Scan};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

/// Paint kits of CS:GO
static KITS: LazyLock<HashSet<u32>> = LazyLock::new(|| include_str!("../../../csgo/paintkits.txt").lines().filter_map(|l| l.trim().parse().ok()).collect());

/// (item, kit that CS:GO lacks) -> kit of the same item that looks closest
static CLOSEST: LazyLock<HashMap<(u16, u32), u32>> = LazyLock::new(|| {
    let lines = include_str!("../../../csgo/kit_substitutes.txt").lines().filter(|l| !l.starts_with('#'));
    lines.filter_map(|l| {
        let mut n = l.split_whitespace().map(|v| v.parse::<u32>().ok());
        Some(((n.next()?? as u16, n.next()??), n.next()??))
    }).collect()
});

const ZEUS: u16 = 31;
/// The one knife that came after CS:GO, and what stands in for it
const KUKRI: u16 = 526;
const BOWIE: u16 = 514;

fn is_knife(def: u16) -> bool {
    matches!(def, 42 | 59 | 500..600)
}

/// Whether CS:GO has this item with this paint
pub fn exists(def: u16, paint: u32) -> bool {
    def != KUKRI && (paint == 0 || (def != ZEUS && KITS.contains(&paint)))
}

/// Key of a replacement in Choice::csgo: the skin that CS:GO lacks
pub fn key(c: &Chosen) -> String {
    format!("{}|{}", c.def, c.paint)
}

/// What CS:GO shows for a skin: itself, the replacement the user picked, or the closest one. Paint 0 is the default look
pub fn shown(c: &Chosen, choice: &Choice) -> Chosen {
    if exists(c.def, c.paint) { return *c; }
    if let Some(r) = choice.csgo.get(&key(c)).filter(|r| exists(r.def, r.paint)) { return *r; }
    let def = if c.def == KUKRI { BOWIE } else { c.def };
    let paint = if def != ZEUS && KITS.contains(&c.paint) { c.paint } else { CLOSEST.get(&(c.def, c.paint)).copied().unwrap_or(0) };
    Chosen { def, paint, ..*c }
}

/// loadout.txt of the export with the player's choice, their own knife and gloves, and only skins that CS:GO has.
/// The player is number 0. Fields of a line: player, class, paint, seed, wear, StatTrak, item
fn loadout(text: &str, scan: &Scan, choice: &Choice) -> String {
    let own = |def: u16, f: Finish| Chosen { def, paint: f.paint, seed: f.seed, wear: f.wear };
    let line = |p: &str, class: &str, c: Chosen, st: &str| {
        let c = shown(&c, choice);
        format!("{p}\t{class}\t{}\t{}\t{:.6}\t{st}\t{}\n", c.paint, c.seed, c.wear, c.def)
    };
    let mut out = String::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        let [p, class, paint, seed, wear, st, def] = f[..] else { continue };
        let mut c = Chosen { def: def.parse().unwrap_or(0), paint: paint.parse().unwrap_or(0), seed: seed.parse().unwrap_or(0), wear: wear.parse().unwrap_or(0.0) };
        let mut st = st;
        if p == "0" {
            let picked = if is_knife(c.def) { choice.knife } else { choice.weapons.get(&c.def.to_string()).copied() };
            if let Some(k) = picked {
                (c, st) = (k, "-1");
            } else if c.paint == 0 && let Some(k) = scan.weapons.iter().chain(&scan.knives).find(|i| i.def == c.def).and_then(|i| i.finish) {
                // the export only knows the skin of what was in hands since the round started
                c = own(c.def, k);
            }
        }
        out += &line(p, class, c, st);
    }
    let gloves = choice.gloves.or_else(|| scan.gloves.as_ref().filter(|g| g.def != 0).and_then(|g| Some(own(g.def, g.finish?))));
    // gloves without a paint don't exist: then the ones of the player model stay
    if let Some(g) = gloves.filter(|g| shown(g, choice).paint != 0) { out += &line("0", "gloves", g, "-1"); }
    out
}

/// Puts the skins into the exported moment
pub fn write(data: &Path, scan: &Scan, choice: &Choice) -> Result<(), String> {
    let p = data.join("loadout.txt");
    let e = |e: std::io::Error| t!("could not write {path}: {e}", path = p.display(), e);
    let text = fs::read_to_string(&p).map_err(e)?;
    fs::write(&p, loadout(&text, scan, choice)).map_err(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skins::Item;

    fn c(def: u16, paint: u32) -> Chosen {
        Chosen { def, paint, seed: 5, wear: 0.1 }
    }

    #[test]
    fn what_csgo_shows() {
        let mut ch = Choice::default();
        // Redline is in both games, Wintergreen came later
        assert_eq!(shown(&c(7, 282), &ch), c(7, 282));
        let auto = shown(&c(7, 1283), &ch);
        assert!(auto.def == 7 && auto.paint != 0 && exists(7, auto.paint));
        ch.csgo.insert(key(&c(7, 1283)), c(7, 44));
        assert_eq!(shown(&c(7, 1283), &ch), c(7, 44));
        // no kukri: the bowie takes its place, with the same paint if it can
        assert_eq!(shown(&c(KUKRI, 44), &ch), c(BOWIE, 44));
        assert_eq!(shown(&c(KUKRI, 0), &ch), c(BOWIE, 0));
        assert_eq!(shown(&c(ZEUS, 1172), &ch).paint, 0);
    }

    #[test]
    fn every_replacement_is_in_csgo() {
        assert!(CLOSEST.len() > 100);
        for ((def, kit), to) in CLOSEST.iter() {
            assert!(!exists(*def, *kit), "{def} {kit} needs none");
            assert!(*to != 0 && exists(if *def == KUKRI { BOWIE } else { *def }, *to), "{def} {kit} -> {to}");
        }
    }

    #[test]
    fn loadout_of_the_player() {
        let text = "0\tweapon_knife\t0\t0\t0\t-1\t507\n0\tweapon_ak47\t44\t1\t0.2\t0\t7\n0\tweapon_awp\t0\t0\t0\t-1\t9\n1\tweapon_ak47\t44\t1\t0.2\t0\t7\n";
        let item = |def, paint| Item { def, class: String::new(), finish: Some(Finish { paint, seed: 3, wear: 0.3 }) };
        let scan = Scan { weapons: vec![item(9, 279)], knives: vec![item(507, 38)], gloves: Some(item(5030, 10037)) };
        let mut ch = Choice::default();
        ch.weapons.insert("7".into(), c(7, 282));
        let own = "0\tweapon_ak47\t282\t5\t0.100000\t-1\t7\n0\tweapon_awp\t279\t3\t0.300000\t-1\t9\n1\tweapon_ak47\t44\t1\t0.200000\t0\t7\n";
        assert_eq!(loadout(text, &scan, &ch), format!("0\tweapon_knife\t38\t3\t0.300000\t-1\t507\n{own}0\tgloves\t10037\t3\t0.300000\t-1\t5030\n"));
        ch.knife = Some(c(515, 44));
        ch.gloves = Some(c(5031, 10013));
        assert_eq!(loadout(text, &scan, &ch), format!("0\tweapon_knife\t44\t5\t0.100000\t-1\t515\n{own}0\tgloves\t10013\t5\t0.100000\t-1\t5031\n"));
    }
}
