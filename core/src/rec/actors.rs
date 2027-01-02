// Other models for the players of a recording ("Skins" step): in a wheelchair, very fat, very thin, on a tiny bike.
// The model of a player is a number in the demo (a hash of the file's path), so in the copy of the demo the
// picked players get the path of an agent hardly anyone has (skins.rs), and the bytes of that agent's file are
// swapped for ours while the game reads it (pixelhook.dll, see pixel.rs). Nothing on disk changes.
// Our models are in res/pixel/actors: <look>_t and <look>_ct, agents of the two sides are put together differently.
use super::pixel::{fits, Out, Pak};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const LOOKS: [&str; 4] = ["wheelchair", "fat", "thin", "bike"];
/// All of them, one for each player
pub const MIX: &str = "mix";
const SIDES: [&str; 2] = ["t", "ct"];
/// Files our models can take, rare agents first. They have to be at least as big as the model
const PLACES: [&[&str]; 2] = [
    &[
        "tm_professional/tm_professional_varf2", "tm_professional/tm_professional_varf5", "tm_professional/tm_professional_varf3", "tm_balkan/tm_balkan_variantk",
        "tm_leet/tm_leet_variantf", "tm_balkan/tm_balkan_varianti", "tm_jungle_raider/tm_jungle_raider_varianta", "tm_balkan/tm_balkan_variantl",
    ],
    &[
        "ctm_diver/ctm_diver_variantc", "ctm_st6/ctm_st6_varianti", "ctm_gendarmerie/ctm_gendarmerie_varianta", "ctm_fbi/ctm_fbi_variantd",
        "ctm_swat/ctm_swat_variante", "ctm_diver/ctm_diver_variantb", "ctm_gendarmerie/ctm_gendarmerie_variante", "ctm_st6/ctm_st6_variantn",
    ],
];
/// What a side wears without agents
const PLAIN: [&str; 2] = ["tm_phoenix/tm_phoenix", "ctm_sas/ctm_sas"];

fn path(name: &str) -> String {
    format!("agents/models/{name}.vmdl")
}

fn file(look: usize, side: usize) -> String {
    format!("{}_{}.vmdl_c", LOOKS[look], SIDES[side])
}

/// Which players get another model, for the copy of the demo
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dress {
    /// steamid and the number of the model
    pub who: HashMap<u64, usize>,
    /// [T, CT] hashes of every model
    pub models: Vec<[u64; 2]>,
    /// and for everybody else who wears an agent our models take the place of
    pub plain: [u64; 2],
}

impl Dress {
    pub fn ours(&self, model: u64) -> bool {
        self.models.iter().any(|m| m.contains(&model))
    }

    /// The side whose agent this is, among ours and the plain ones
    pub fn side(&self, model: u64) -> Option<usize> {
        (0..2).find(|&s| model == self.plain[s] || self.models.iter().any(|m| m[s] == model))
    }
}

/// Every look always has the same place, whether it's needed or not: the copy of the demo and the game have to agree
fn places(pak: &Pak) -> Result<Vec<[&'static str; 2]>, String> {
    let dir = super::pixel::res_dir().join("actors");
    let mut taken = HashSet::new();
    let mut out = vec![[""; 2]; LOOKS.len()];
    for (look, at) in out.iter_mut().enumerate() {
        for side in 0..2 {
            let file = dir.join(file(look, side));
            let free = PLACES[side].iter().find(|n| !taken.contains(*n) && pak.entry(&format!("{}_c", path(n))).is_some_and(|e| fits(e, &file)));
            at[side] = free.ok_or(t!("The player models don't fit this version of CS2, turn them off on the Skins step"))?;
            taken.insert(at[side]);
        }
    }
    Ok(out)
}

/// `who` in the order the models are given out, see pick()
pub fn dress(cs2: &str, who: &[u64], look: &str) -> Result<Dress, String> {
    let hash = |n: [&str; 2]| n.map(|n| crate::skins::model_hash(&path(n)));
    let models: Vec<_> = places(&Pak::open(&super::pixel::csgo_dir(cs2)?)?)?.into_iter().map(hash).collect();
    let one = LOOKS.iter().position(|l| *l == look);
    Ok(Dress { who: who.iter().enumerate().map(|(i, id)| (*id, one.unwrap_or(i % models.len()))).collect(), models, plain: hash(PLAIN) })
}

/// The models and their textures for a launch of the game
pub(super) fn put(out: &mut Out, res: &Path, csgo: &Path) -> Result<(), String> {
    for (look, at) in places(out.pak)?.iter().enumerate() {
        for side in 0..2 {
            out.swap(&format!("{}_c", path(at[side])), &res.join("actors").join(file(look, side)));
        }
    }
    super::pixel::copy_materials(&res.join("actors").join("materials"), csgo)
}

/// Who "enemies", "mates" and "all" are for the players whose moments are recorded. Team by team and shuffled inside
/// of a team, but the same way every time: a player looks the same in all videos of a match
pub fn pick<'a>(mode: &str, moments: impl Iterator<Item = (&'a str, &'a [crate::demo::Member])>) -> Vec<u64> {
    let mut who = HashSet::new();
    for (player, roster) in moments {
        // the sides change at halftime, but for both teams at once
        let Some(team) = roster.iter().find(|m| m.id == player).map(|m| m.team) else { continue };
        who.extend(roster.iter().filter(|m| match mode {
            "enemies" => m.team != team,
            "mates" => m.team == team && m.id != player,
            "all" => true,
            _ => false,
        }).filter_map(|m| Some((m.id.parse::<u64>().ok()?, m.team))));
    }
    let mut who: Vec<_> = who.into_iter().collect();
    who.sort_by_key(|&(id, team)| (team, id.wrapping_mul(0x9E37_79B9_7F4A_7C15), id));
    who.into_iter().map(|w| w.0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::Member;

    #[test]
    fn sides_are_counted_from_the_recorded_player() {
        let roster: Vec<Member> = [("1", 2), ("2", 2), ("3", 3), ("4", 3)].into_iter().map(|(id, team)| Member { id: id.into(), team, ..Member::default() }).collect();
        let of = |mode: &str, players: &[&str]| {
            let mut v = pick(mode, players.iter().map(|p| (*p, roster.as_slice())));
            v.sort();
            v
        };
        assert_eq!(of("enemies", &["1"]), [3, 4]);
        assert_eq!(of("mates", &["1"]), [2]);
        assert_eq!(of("all", &["1"]), [1, 2, 3, 4]);
        assert!(of("none", &["1"]).is_empty());
        assert_eq!(of("enemies", &["1", "3"]), [1, 2, 3, 4]);
    }

    #[test]
    fn a_mix_is_even_in_both_teams() {
        let roster: Vec<Member> = (0..10u64).map(|i| Member { id: (76561199000000000 + i * 7919).to_string(), team: 2 + (i % 2) as i64, ..Member::default() }).collect();
        let who = pick("all", [(roster[0].id.as_str(), roster.as_slice())].into_iter());
        assert_eq!(who, pick("all", [(roster[3].id.as_str(), roster.as_slice())].into_iter()));
        for team in who.chunks(5) {
            assert_eq!(team.iter().map(|id| (id - 76561199000000000) / 7919 % 2).collect::<HashSet<_>>().len(), 1);
        }
    }

    /// Needs CS2 on this PC: all models find a place in its files
    #[test]
    #[ignore]
    fn models_fit_the_game() {
        let cs2 = crate::settings::load().paths.cs2;
        let d = dress(&cs2, &[1, 2, 3, 4, 5], MIX).unwrap();
        assert_eq!(d.models.iter().flatten().chain(&d.plain).collect::<HashSet<_>>().len(), LOOKS.len() * 2 + 2);
        assert_eq!([1, 2, 3, 4, 5].map(|i| d.who[&i]), [0, 1, 2, 3, 0]);
        assert_eq!(dress(&cs2, &[1, 2], "fat").unwrap().who, [(1, 1), (2, 1)].into());
    }
}
