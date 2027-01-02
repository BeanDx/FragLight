// Skins by rewriting a copy of the .dem: nothing is injected into the game, the original isn't changed.
//
// In a CS2 demo an item's skin lives in its attributes: 6 = paint kit, 7 = seed, 8 = wear.
// (m_AttributeManager.m_Item.m_NetworkedDynamicAttributes.m_Attributes.NNNN). Items that already
// have a skin get those values replaced. Default finishes (stock knife, stock guns) have no
// attributes at all: for them the attributes are appended to the item's attribute vector when the
// entity is created (source2-demo's writer re-encodes that entity's field list, see add_entity_fields).
use crate::rec::actors::Dress;
use serde::{Deserialize, Serialize};
use source2_demo::prelude::*;
use source2_demo::proto::{c_demo_string_tables::ItemsT, CDemoStringTables};
use source2_demo::writer::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::thread;

const ITEM_ATTRS: &str = "m_AttributeManager.m_Item.m_NetworkedDynamicAttributes.m_Attributes.";
// the attribute vector itself: its value is the number of attributes
const ITEM_DEF: &str = "m_AttributeManager.m_Item.m_iItemDefinitionIndex";
const GLOVE_ATTRS: &str = "m_EconGloves.m_NetworkedDynamicAttributes.m_Attributes.";
const GLOVE_DEF: &str = "m_EconGloves.m_iItemDefinitionIndex";
// the client puts the gloves on again when this counter changes
const GLOVES_CHANGED: &str = "m_nEconGlovesChanged";
const MESH_MASK: &str = "CBodyComponent.m_skeletonInstance.m_modelState.m_MeshGroupMask";
const BODYGROUP_0: &str = "CBodyComponent.m_skeletonInstance.m_modelState.m_nBodyGroupChoices.0000";
const BODYGROUP_1: &str = "CBodyComponent.m_skeletonInstance.m_modelState.m_nBodyGroupChoices.0001";

// Weapon models have two bodies: the CS2 one (bodygroup 0 = 0, mask bit 0) and the legacy one
// (1, bit 1) that old skins are drawn on. The server picks it by the skin, so a swapped skin
// needs the body switched too, or its texture lands in the wrong places. Knives have one body.
fn legacy_body_fields(e: &Entity, paint: u32) -> Vec<(String, FieldValue)> {
    if is_knife(e.class().name()) { return Vec::new(); }
    let legacy = u16::try_from(paint).is_ok_and(|p| crate::skins_legacy::LEGACY_PAINTS.binary_search(&p).is_ok());
    let mut out = Vec::new();
    if let Ok(FieldValue::Unsigned64(mask)) = e.get_property(MESH_MASK) {
        let (from, to) = if legacy { (1u64, 2u64) } else { (2, 1) };
        if mask & from != 0 && mask & to == 0 {
            out.push((MESH_MASK.to_string(), FieldValue::Unsigned64(mask & !from | to)));
        }
    }
    if prop_u32(e, BODYGROUP_0).is_some_and(|b| b != legacy as u32) {
        out.push((BODYGROUP_0.to_string(), FieldValue::Signed32(legacy as i32)));
    }
    out
}

// Where an agent model keeps its gloves: a bodygroup with two meshes, the default gloves and
// none (econ gloves are a separate model). Seen in demos: models with two bodygroups of meshes
// have the gloves second (bodygroup 1, mask bits 2-3), models with one have them first
// (bodygroup 0, bits 0-1). Returns the bodygroup field and the mask bit of the default gloves.
fn glove_bodygroup(mask: u64) -> (&'static str, u64) {
    if mask & 0b1100 != 0 {
        (BODYGROUP_1, 1 << 2)
    } else {
        (BODYGROUP_0, 1 << 0)
    }
}

// The mask and the choices of a pawn for the agents our models are made of. An agent has the bodygroup "body with
// gloves, without them, first person" (4 bits) and on the CT side also "defuse kit: no, yes" (2 bits). The plain CT
// agent has the kit first, the bought ones second. None: nothing to go by yet
fn mask_for(side: usize, mask: u64) -> Option<(u64, Vec<u32>)> {
    let (body, kit) = match mask {
        m if m & 0b110000 != 0 => (m & 0b1111, m >> 4 & 0b11),
        m if m & 0b1100 != 0 => (m >> 2, m & 0b11),
        m => (m, 1),
    };
    if body == 0 || kit == 0 { return None; }
    Some(if side == 0 { (body, vec![body.trailing_zeros()]) } else { (kit | body << 2, vec![kit.trailing_zeros(), body.trailing_zeros()]) })
}
const ATTR_PAINT: u16 = 6;
const ATTR_SEED: u16 = 7;
const ATTR_WEAR: u16 = 8;
// fields of one attribute slot, as the game sends them for a real skin
const ATTR_FIELDS: [&str; 5] = ["m_iAttributeDefinitionIndex", "m_iRawValue32", "m_flInitialValue", "m_nRefundableCurrency", "m_bSetBonus"];
// The entity index is the low 14 bits of a network handle
const HANDLE_INDEX: u32 = 0x3FFF;

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct Finish {
    pub paint: u32,
    pub seed: u32,
    pub wear: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Item {
    pub def: u16,
    pub class: String,
    // None: the item has no skin attributes in the demo (default finish), nothing to change
    pub finish: Option<Finish>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Scan {
    pub weapons: Vec<Item>,
    // the player's knives over the whole demo: they can differ between T and CT
    pub knives: Vec<Item>,
    pub gloves: Option<Item>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Plan {
    // key is the weapon definition index (7 = AK-47) as a string, like in the JSON
    #[serde(default)]
    pub weapons: HashMap<String, Finish>,
    // one knife for the whole highlight: all of the player's knives become it (T and CT)
    #[serde(default)]
    pub knife: Option<KnifePlan>,
    #[serde(default)]
    pub gloves: Option<GlovesPlan>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct KnifePlan {
    pub def: u16,
    // None: the knife has no skin data in the demo, only the model changes
    pub finish: Option<Finish>,
}

// Knife model: the item index only changes labels (killfeed, HUD); the 3D model comes from
// m_hModel, a hash of the model path: MurmurHash64B with seed 0xEDABCDEF of
// "weapons/models/knife/<folder>/weapon_<folder>.vmdl" (checked against every knife in the test demo).
const MODEL_FIELD: &str = "CBodyComponent.m_skeletonInstance.m_modelState.m_hModel";
// (item index, model folder, item class name)
const KNIFE_MODELS: &[(u16, &str, &str)] = &[
    (42, "knife_default_ct", "weapon_knife"), (59, "knife_default_t", "weapon_knife_t"),
    (500, "knife_bayonet", "weapon_bayonet"), (503, "knife_css", "weapon_knife_css"),
    (505, "knife_flip", "weapon_knife_flip"), (506, "knife_gut", "weapon_knife_gut"),
    (507, "knife_karambit", "weapon_knife_karambit"), (508, "knife_m9", "weapon_knife_m9_bayonet"),
    (509, "knife_tactical", "weapon_knife_tactical"), (512, "knife_falchion", "weapon_knife_falchion"),
    (514, "knife_bowie", "weapon_knife_survival_bowie"), (515, "knife_butterfly", "weapon_knife_butterfly"),
    (516, "knife_push", "weapon_knife_push"), (517, "knife_cord", "weapon_knife_cord"),
    (518, "knife_canis", "weapon_knife_canis"), (519, "knife_ursus", "weapon_knife_ursus"),
    (520, "knife_navaja", "weapon_knife_gypsy_jackknife"), (521, "knife_outdoor", "weapon_knife_outdoor"),
    (522, "knife_stiletto", "weapon_knife_stiletto"), (523, "knife_talon", "weapon_knife_widowmaker"),
    (525, "knife_skeleton", "weapon_knife_skeleton"), (526, "knife_kukri", "weapon_knife_kukri"),
];

// m_nSubclassID picks the weapon description (vdata): without the right one the client keeps the
// model but draws no finish and shows no skin name. It's the CUtlStringToken of the item class
// name: MurmurHash2 with seed 0x31415926 of "weapon_knife_butterfly" (checked against every
// knife in a FACEIT demo: default CT/T, Flip, Huntsman, Falchion, Butterfly, Talon).
//
// The game loads a new knife model synchronously only while loading the demo. A knife created
// mid-game with a model that isn't loaded yet ends up without its finish. That's why every knife
// of the player over the whole demo gets swapped: the very first one, created on load, pulls the model in.
const SUBCLASS_FIELD: &str = "m_nSubclassID";
fn subclass_token(def: u16) -> Option<u32> {
    let class = KNIFE_MODELS.iter().find(|k| k.0 == def)?.2;
    Some(murmur2(class.as_bytes(), 0x31415926))
}

fn murmur2(data: &[u8], seed: u32) -> u32 {
    const M: u32 = 0x5bd1e995;
    let mut h = seed ^ data.len() as u32;
    let chunks = data.chunks_exact(4);
    let tail = chunks.remainder();
    for c in chunks {
        let mut k = u32::from_le_bytes(c.try_into().unwrap());
        k = k.wrapping_mul(M);
        k ^= k >> 24;
        h = h.wrapping_mul(M) ^ k.wrapping_mul(M);
    }
    if tail.len() >= 3 { h ^= (tail[2] as u32) << 16; }
    if tail.len() >= 2 { h ^= (tail[1] as u32) << 8; }
    if !tail.is_empty() { h ^= tail[0] as u32; h = h.wrapping_mul(M); }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^ (h >> 15)
}

fn knife_model_hash(def: u16) -> Option<u64> {
    let dir = KNIFE_MODELS.iter().find(|k| k.0 == def)?.1;
    Some(model_hash(&format!("weapons/models/knife/{dir}/weapon_{dir}.vmdl")))
}

/// What m_hModel holds for a model
pub(crate) fn model_hash(path: &str) -> u64 {
    murmur64b(path.as_bytes(), 0xEDABCDEF)
}

// 64-bit MurmurHash2, the 32-bit platform variant (MurmurHash64B); Source 2 hashes resource paths with it
fn murmur64b(data: &[u8], seed: u64) -> u64 {
    const M: u32 = 0x5bd1e995;
    const R: u32 = 24;
    let mix = |mut k: u32| { k = k.wrapping_mul(M); k ^= k >> R; k.wrapping_mul(M) };
    let rd = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let (mut h1, mut h2) = ((seed as u32) ^ (data.len() as u32), (seed >> 32) as u32);
    let (mut i, mut len) = (0, data.len());
    while len >= 8 {
        h1 = h1.wrapping_mul(M) ^ mix(rd(i));
        h2 = h2.wrapping_mul(M) ^ mix(rd(i + 4));
        i += 8;
        len -= 8;
    }
    if len >= 4 {
        h1 = h1.wrapping_mul(M) ^ mix(rd(i));
        i += 4;
        len -= 4;
    }
    if len >= 3 { h2 ^= (data[i + 2] as u32) << 16; }
    if len >= 2 { h2 ^= (data[i + 1] as u32) << 8; }
    if len >= 1 { h2 ^= data[i] as u32; h2 = h2.wrapping_mul(M); }
    h1 ^= h2 >> 18; h1 = h1.wrapping_mul(M);
    h2 ^= h1 >> 22; h2 = h2.wrapping_mul(M);
    h1 ^= h2 >> 17; h1 = h1.wrapping_mul(M);
    h2 ^= h1 >> 19; h2 = h2.wrapping_mul(M);
    ((h1 as u64) << 32) | h2 as u64
}

// Attribute fields that make the item carry this finish: values of the paint/seed/wear slots that
// differ, and new slots (plus the new vector size) for the ones the item doesn't have at all.
// Empty once the item already has the finish.
fn finish_fields(e: &Entity, attrs: &str, f: &Finish) -> Vec<(String, FieldValue)> {
    let vector = attrs.trim_end_matches('.');
    let count = prop_u32(e, vector).unwrap_or(0);
    let want = [(ATTR_PAINT, f.paint as f32), (ATTR_SEED, f.seed as f32), (ATTR_WEAR, f.wear)];
    let mut out = Vec::new();
    let mut have = HashSet::new();
    for i in 0..count {
        let Some(def) = prop_u32(e, &format!("{attrs}{i:04}.m_iAttributeDefinitionIndex")) else { continue };
        let Some(&(_, v)) = want.iter().find(|(d, _)| *d as u32 == def) else { continue };
        have.insert(def as u16);
        let raw = e.get_property(&format!("{attrs}{i:04}.m_iRawValue32")).ok().and_then(as_f32);
        if raw != Some(v) {
            out.push((format!("{attrs}{i:04}.m_iRawValue32"), FieldValue::Float(v)));
            out.push((format!("{attrs}{i:04}.m_flInitialValue"), FieldValue::Float(v)));
        }
    }
    let mut n = count;
    for (def, v) in want {
        if have.contains(&def) { continue; }
        let values = [FieldValue::Unsigned16(def), FieldValue::Float(v), FieldValue::Float(v), FieldValue::Signed32(0), FieldValue::Boolean(false)];
        for (field, value) in ATTR_FIELDS.iter().zip(values) {
            out.push((format!("{attrs}{n:04}.{field}"), value));
        }
        n += 1;
    }
    if n != count { out.push((vector.to_string(), FieldValue::Unsigned32(n))); }
    out
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct GlovesPlan {
    pub def: u16,
    pub finish: Finish,
}

fn is_weapon(class: &str) -> bool {
    class.starts_with("CWeapon") || matches!(class, "CAK47" | "CDEagle" | "CKnife" | "CKnifeGG")
}
fn is_knife(class: &str) -> bool {
    class.starts_with("CKnife")
}

fn as_u32(v: &FieldValue) -> Option<u32> {
    match v {
        FieldValue::Unsigned8(x) => Some(*x as u32),
        FieldValue::Unsigned16(x) => Some(*x as u32),
        FieldValue::Unsigned32(x) => Some(*x),
        FieldValue::Unsigned64(x) => Some(*x as u32),
        FieldValue::Signed32(x) => Some(*x as u32),
        _ => None,
    }
}
fn as_f32(v: &FieldValue) -> Option<f32> {
    if let FieldValue::Float(x) = v { Some(*x) } else { None }
}
fn prop_u32(e: &Entity, name: &str) -> Option<u32> {
    e.get_property(name).ok().and_then(as_u32)
}

fn as_u64(v: &FieldValue) -> Option<u64> {
    if let FieldValue::Unsigned64(x) = v { Some(*x) } else { None }
}
fn pawn_steamid(ctx: &Context, pawn: &Entity) -> Option<u64> {
    let c = ctx.entities().get_by_index((prop_u32(pawn, "m_hController")? & HANDLE_INDEX) as usize).ok()?;
    c.get_property("m_steamID").ok().and_then(as_u64)
}
fn pawn_index(ctx: &Context, steamid: u64) -> Option<u32> {
    ctx.entities().iter()
        .filter(|e| e.class().name() == "CCSPlayerController")
        .find(|e| matches!(e.get_property("m_steamID"), Ok(FieldValue::Unsigned64(id)) if *id == steamid))
        .and_then(|c| prop_u32(c, "m_hPlayerPawn"))
        .map(|h| h & HANDLE_INDEX)
}

/// The weapon a player's handle points to. A dead player keeps the handles of what they had, and the place of a weapon that is
/// gone goes to a new one, of any player: only the number of the handle tells them apart
fn weapon_at<'a>(ctx: &'a Context, handle: u32) -> Option<&'a Entity> {
    ctx.entities().get_by_index((handle & HANDLE_INDEX) as usize).ok().filter(|w| w.handle() == handle && is_weapon(w.class().name()))
}

fn read_finish(e: &Entity, attrs: &str) -> Option<Finish> {
    let (mut paint, mut seed, mut wear) = (None, 0.0, 0.0);
    // slots past the vector size are leftovers (from the class baseline: another player's skin)
    let count = prop_u32(e, attrs.trim_end_matches('.')).unwrap_or(32).min(32);
    for i in 0..count {
        let Some(def) = prop_u32(e, &format!("{attrs}{i:04}.m_iAttributeDefinitionIndex")) else { break };
        let raw = e.get_property(&format!("{attrs}{i:04}.m_iRawValue32")).ok().and_then(as_f32).unwrap_or(0.0);
        match def as u16 {
            ATTR_PAINT => paint = Some(raw),
            ATTR_SEED => seed = raw,
            ATTR_WEAR => wear = raw,
            _ => {}
        }
    }
    paint.map(|p| Finish { paint: p as u32, seed: seed as u32, wear })
}

fn item_of(e: &Entity) -> Option<Item> {
    Some(Item { def: prop_u32(e, ITEM_DEF)? as u16, class: e.class().name().to_string(), finish: read_finish(e, ITEM_ATTRS) })
}

// Heavy demo parse: the writer and parser need a big stack (they overflow the 1 MB main thread one)
fn big_stack<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    thread::Builder::new().stack_size(512 << 20).spawn(f).map_err(|e| e.to_string())?
        .join().map_err(|_| t!("demo parsing crashed").to_string())?
}

// --- finding the player's items in the picked clips ---

// A weapon instance is recognized by any of: entity handle, item ID (can be zero on servers with
// skin plugins) or the skin owner's account. One sign alone isn't reliable: the same weapon shows
// up under different handles (full snapshots, recreation).
#[derive(Hash, PartialEq, Eq, Clone, Copy, Debug)]
enum ItemId {
    Handle(u32),
    Econ(u32, u32),
}

fn item_ids(e: &Entity) -> Vec<ItemId> {
    let mut ids = vec![ItemId::Handle(e.handle())];
    let econ = (prop_u32(e, "m_AttributeManager.m_Item.m_iItemIDHigh"), prop_u32(e, "m_AttributeManager.m_Item.m_iItemIDLow"));
    if let (Some(h), Some(l)) = econ { if (h, l) != (0, 0) { ids.push(ItemId::Econ(h, l)); } }
    ids
}

const STEAM64_BASE: u64 = 76561197960265728;
// item ID for stock items that get a skin (any non-zero value; skin plugins use this one)
const FAKE_ITEM_ID: u32 = 16384;
fn owned_skin(e: &Entity, steamid: u64) -> bool {
    prop_u32(e, "m_AttributeManager.m_Item.m_iAccountID").is_some_and(|a| a as u64 + STEAM64_BASE == steamid)
}

#[derive(Default)]
struct Scanner {
    steamid: u64,
    ranges: Vec<(u32, u32)>,
    weapons: BTreeMap<u16, Item>,
    knives: BTreeMap<u16, Item>,
    gloves: Option<Item>,
    // instances the player held in the clips (guns and knives), those are what we change
    weapon_ids: HashMap<ItemId, u16>,
}

impl Observer for Scanner {
    fn interests(&self) -> Interests {
        Interests::TICK_END | Interests::ENTITY_STATE
    }
    fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
        let t = ctx.tick();
        if t % 8 != 0 { return Ok(()); }
    // guns only from the picked clips, knives from the whole demo (see KnifePlan)
        let in_clips = self.ranges.iter().any(|&(a, b)| t >= a && t <= b);
        let Some(pi) = pawn_index(ctx, self.steamid) else { return Ok(()) };
        let Ok(pawn) = ctx.entities().get_by_index(pi as usize) else { return Ok(()) };

        if let Some(h) = prop_u32(pawn, "m_pWeaponServices.m_hActiveWeapon").filter(|_| in_clips) {
            if let Some(w) = weapon_at(ctx, h) {
                if !is_knife(w.class().name()) {
                    if let Some(item) = item_of(w) {
            // stock instances too: their skin attributes get added
                        for id in item_ids(w) { self.weapon_ids.insert(id, item.def); }
            // prefer the skinned one if the player held both a default and a skinned instance
                        let better = self.weapons.get(&item.def).is_none_or(|old| old.finish.is_none());
                        if better { self.weapons.insert(item.def, item); }
                    }
                }
            }
        }
        // knives from all of the player's weapons, even if they never pulled it out in a clip
        for i in 0..16 {
            let Some(h) = prop_u32(pawn, &format!("m_pWeaponServices.m_hMyWeapons.{i:04}")) else { break };
            if let Some(w) = weapon_at(ctx, h) {
                if is_knife(w.class().name()) {
                    if let Some(item) = item_of(w) {
            // remember the knife even without a skin: its model can still be swapped
                        for id in item_ids(w) { self.weapon_ids.insert(id, item.def); }
                        let better = self.knives.get(&item.def).is_none_or(|old| old.finish.is_none());
                        if better { self.knives.insert(item.def, item); }
                    }
                }
            }
        }
        if in_clips && self.gloves.as_ref().is_none_or(|g| g.finish.is_none()) {
            let def = prop_u32(pawn, GLOVE_DEF).unwrap_or(0) as u16;
            self.gloves = Some(Item { def, class: "gloves".into(), finish: read_finish(pawn, GLOVE_ATTRS) });
        }
        Ok(())
    }
}

fn run_scan(path: &str, steamid: u64, ranges: Vec<(u32, u32)>) -> Result<Scanner, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut parser = Parser::from_reader(BufReader::new(file)).map_err(|e| e.to_string())?;
    let s = parser.register_observer::<Scanner>();
    {
        let mut s = s.borrow_mut();
        s.steamid = steamid;
        s.ranges = ranges;
    }
    parser.run_to_end().map_err(|e| e.to_string())?;
    let s = std::mem::take(&mut *s.borrow_mut());
    Ok(s)
}

pub fn scan_items(path: String, steamid: String, ranges: Vec<(u32, u32)>) -> Result<Scan, String> {
    let steamid: u64 = steamid.parse().map_err(|_| t!("invalid steamid"))?;
    big_stack(move || {
        let s = run_scan(&path, steamid, ranges)?;
        Ok(Scan { weapons: s.weapons.into_values().collect(), knives: s.knives.into_values().collect(), gloves: s.gloves })
    })
}

// --- rewriting skins ---

const LEFT_HANDED: &str = "m_bLeftHanded";

// A skin is sent into the demo once, when the weapon is created, and the owner may not exist yet
// at that moment (or the weapon gets picked up later). So we change by the instance IDs the scanner
// found: the same gun looks the same whoever ends up holding it.
#[derive(Default)]
struct Painter {
    steamid: u64,
    plan: Plan,
    weapon_ids: HashMap<ItemId, u16>,
    // original knife index by instance handle (after the swap the state already holds the new one)
    orig_def: HashMap<u32, u16>,
    // AnimAssetData table: without the new knife model's skeleton row the game crashes loading it.
    // Keys and the knife row value from the original table, how many rows it had when created
    // and how many we inserted (later row indices shift by that much).
    anim_keys: HashSet<String>,
    anim_knife_value: Option<Vec<u8>>,
    anim_base: Option<i32>,
    anim_inserted: Vec<(String, Vec<u8>)>,
    changed: u32,
    // leave out the end of the match (see END_OF_MATCH), and the match phase before it
    no_end: bool,
    phase: Option<FieldValue>,
    // the tick the match was over, and the one the player left the server after it
    over: Option<u32>,
    left: Option<u32>,
    checked: u32,
    // ticks the recording seeks back to from the end of their round (see drops_full_packet)
    seeks: Vec<u32>,
    right_hand: bool,
    dress: Option<Dress>,
    // whose body a pawn is, by its handle: a dead one soon has no controller any more
    bodies: HashMap<u32, u64>,
    // bots have no steamid, so they look like somebody of their team: by handle and side
    bots: HashMap<(u32, usize), Option<usize>>,
}

/// What a copy of a demo is made with
#[derive(Default)]
pub struct Rewrite {
    pub steamid: String,
    /// picked clips, for the skins
    pub ranges: Vec<(u32, u32)>,
    /// None: the items stay as they are
    pub plan: Option<Plan>,
    /// leave out the end of match screen
    pub no_end: bool,
    /// where the recording seeks back to from the end of a round
    pub seeks: Vec<u32>,
    /// the player holds everything in the right hand
    pub right_hand: bool,
    /// the input already has the skins of other players: what this one held is looked up in the demo without them
    pub original: Option<String>,
    /// the match's last kill, when the end of match screen is already cut out of the input
    pub over: Option<u32>,
    /// other models for some of the players
    pub dress: Option<Dress>,
}

#[derive(Debug, Default)]
pub struct Rewritten {
    /// how many values changed
    pub changed: u32,
    /// the match's last kill, and when the player left after it (with no_end)
    pub over: Option<u32>,
    pub left: Option<u32>,
}

// Longer than any round with its freeze time (ticks)
const ROUND_MAX: u32 = 64 * 180;
// The game seeks from the nearest full snapshot before the target, they come once a minute. When that one is
// inside the same round, the start of the round isn't replayed and "TERRORISTS WIN" stays on the screen.
// Without the snapshots of that round the game starts from an earlier one and takes the banner off.
fn drops_full_packet(seeks: &[u32], tick: u32) -> bool {
    seeks.iter().any(|&s| tick <= s && s - tick < ROUND_MAX)
}

// On the tick of the match's last kill the game gets this message and the phase "match over", and at once
// covers the picture with the score, the line-up of the team and the player cards. That screen stays
// even after seeking back, so the victim POV replay of the last kill was recorded with it on top.
const END_OF_MATCH: i32 = 375; // CS_UM_EndOfMatchAllPlayersData
const RULES: &str = "CCSGameRulesProxy";
const PHASE: &str = "m_pGameRules.m_gamePhase";
const PHASE_OVER: u32 = 5;

const ANIM_TABLE: &str = "AnimAssetData";
// The knife skeleton row value is the same for all knives: bones weapon, weapon_offset, econ
const KNIFE_SKELETON_VALUE: &[u8] = b"\x01\x00\x00\x00\x03\x00\x00\x00weapon\0weapon_offset\0econ\0\0\0\0\0\0";

fn knife_skeleton_key(def: u16) -> Option<String> {
    let dir = KNIFE_MODELS.iter().find(|k| k.0 == def)?.1;
    Some(format!("animation/skeletons/weapons/{dir}.vnmskel"))
}

impl Painter {
    // The pawn belongs to the player if its controller has the right steamid
    fn is_player_pawn(&self, ctx: &Context, pawn: &Entity) -> bool {
        pawn_steamid(ctx, pawn) == Some(self.steamid)
    }

    // The sides change and the model of the class baseline isn't sent, so the model is checked on every update.
    // Which parts of it are seen goes by the order of the parts, and that one isn't the same in all agents
    fn dress_fields(&mut self, ctx: &Context, e: &Entity, out: &mut Vec<(String, FieldValue)>) {
        let Some(now) = e.get_property(MODEL_FIELD).ok().and_then(as_u64) else { return };
        let new = self.pawn_model(ctx, e, now);
        out.extend(new.map(|m| (MODEL_FIELD.to_string(), FieldValue::Unsigned64(m))));
        let (Some(d), model) = (&self.dress, new.unwrap_or(now)) else { return };
        let Some(side) = d.side(model) else { return };
        // the gloves of the picked player may have changed it just now
        let sent = out.iter().rev().find(|(n, _)| n == MESH_MASK).and_then(|(_, v)| as_u64(v));
        let Some(mask) = sent.or_else(|| e.get_property(MESH_MASK).ok().and_then(as_u64)) else { return };
        let Some((mask, groups)) = mask_for(side, mask) else { return };
        out.retain(|(n, _)| ![MESH_MASK, BODYGROUP_0, BODYGROUP_1].contains(&n.as_str()));
        if e.get_property(MESH_MASK).ok().and_then(as_u64) != Some(mask) {
            out.push((MESH_MASK.to_string(), FieldValue::Unsigned64(mask)));
        }
        for (name, n) in [BODYGROUP_0, BODYGROUP_1].into_iter().zip(groups) {
            if prop_u32(e, name).is_some_and(|have| have != n) {
                out.push((name.to_string(), FieldValue::Signed32(n as i32)));
            }
        }
    }

    // Another model for this pawn, None: it stays as it is
    fn pawn_model(&mut self, ctx: &Context, pawn: &Entity, now: u64) -> Option<u64> {
        let d = self.dress.as_ref()?;
        let side = (prop_u32(pawn, "m_iTeamNum")? as usize).checked_sub(2).filter(|s| *s < 2 && now != 0)?;
        let id = match pawn_steamid(ctx, pawn) {
            Some(id) => {
                self.bodies.insert(pawn.handle(), id);
                id
            }
            None => *self.bodies.get(&pawn.handle())?,
        };
        let look = if id != 0 {
            d.who.get(&id).copied()
        } else if let Some(known) = self.bots.get(&(pawn.handle(), side)) {
            *known
        } else {
            let mut team = ctx.entities().iter()
                .filter(|e| e.class().name() == "CCSPlayerController" && prop_u32(e, "m_iTeamNum") == Some(side as u32 + 2))
                .filter_map(|e| e.get_property("m_steamID").ok().and_then(as_u64)).filter(|id| *id != 0).peekable();
            // nobody of the team is here yet: decided later
            team.peek()?;
            let with = team.find_map(|id| d.who.get(&id).copied());
            self.bots.insert((pawn.handle(), side), with);
            with
        };
        let want = match look {
            Some(l) => d.models[l][side],
            None if d.ours(now) => d.plain[side],
            None => now,
        };
        (want != now).then_some(want)
    }

    // What to do with a gun or knife: (original index, new model index, finish), None if nothing
    fn weapon_target(&self, e: &Entity) -> Option<(u16, Option<u16>, Option<Finish>)> {
        let cur = prop_u32(e, ITEM_DEF)? as u16;
        // original item model: after the swap the state holds the new index,
        // so for knives we remember the original index per instance
        if is_knife(e.class().name()) {
            let orig = self.orig_def.get(&e.handle()).copied().unwrap_or(cur);
            let k = self.plan.knife?;
            Some((orig, (k.def != orig).then_some(k.def), k.finish))
        } else {
            Some((cur, None, Some(*self.plan.weapons.get(&cur.to_string())?)))
        }
    }

    // an instance the player held, or with the player's own skin
    fn is_mine(&self, e: &Entity) -> bool {
        item_ids(e).iter().any(|id| self.weapon_ids.contains_key(id)) || owned_skin(e, self.steamid)
    }

    fn finish_field(e: &Entity, attrs: &str, rest: &str, f: &Finish) -> Option<FieldValue> {
        let (slot, field) = rest.split_once('.')?;
        if field != "m_iRawValue32" && field != "m_flInitialValue" { return None; }
        let def = prop_u32(e, &format!("{attrs}{slot}.m_iAttributeDefinitionIndex"))? as u16;
        let v = match def {
            ATTR_PAINT => f.paint as f32,
            ATTR_SEED => f.seed as f32,
            ATTR_WEAR => f.wear,
            _ => return None,
        };
        Some(FieldValue::Float(v))
    }
}

impl DemoRewriter for Painter {
        // the writer records interests at registration, before the plan is set, so always all of them
    fn interests(&self) -> RewriteInterests {
        RewriteInterests::ENTITY_FIELDS | RewriteInterests::STRING_TABLE_ENTRIES | RewriteInterests::DEMO_STRING_TABLES
            | RewriteInterests::PACKET_MESSAGE | RewriteInterests::DEMO_MESSAGE
    }

    fn rewrite_demo_message(&mut self, _: &Context, tick: u32, kind: EDemoCommands, _: &[u8]) -> Result<MessageRewrite, ParserError> {
        let drop = kind == EDemoCommands::DemFullPacket && drops_full_packet(&self.seeks, tick);
        Ok(if drop { MessageRewrite::Drop } else { MessageRewrite::Keep })
    }

    fn rewrite_packet_message(&mut self, ctx: &Context, tick: u32, kind: i32, _: &[u8]) -> Result<MessageRewrite, ParserError> {
        // before the first tick the number is u32::MAX
        if self.over.is_some_and(|o| tick >= o && tick != u32::MAX) && self.left.is_none() && tick != self.checked {
            self.checked = tick;
            let here = ctx.entities().iter().any(|e| {
                e.class().name() == "CCSPlayerController" && prop_u32(e, "m_iConnected") == Some(0)
                    && matches!(e.get_property("m_steamID"), Ok(FieldValue::Unsigned64(id)) if *id == self.steamid)
            });
            if !here { self.left = Some(tick); }
        }
        if !self.no_end || kind != END_OF_MATCH { return Ok(MessageRewrite::Keep); }
        self.over.get_or_insert(tick);
        self.changed += 1;
        Ok(MessageRewrite::Drop)
    }

    // AnimAssetData rows: on table creation remember the keys (and the knife row value),
    // shift indices by the number of inserted rows in later updates
    fn rewrite_string_table_entry(&mut self, _: &Context, _: u32, table: &str, entry: &mut StringTableEntryUpdate) -> Result<(), ParserError> {
        if table != ANIM_TABLE { return Ok(()); }
        match self.anim_base {
            None => {
                if let Some(k) = entry.key() {
                    if k.contains("/weapons/knife_") && self.anim_knife_value.is_none() {
                        self.anim_knife_value = entry.value().map(<[u8]>::to_vec);
                    }
                    self.anim_keys.insert(k.to_string());
                }
            }
            Some(base) => {
                let shift = self.anim_inserted.len() as i32;
                if shift > 0 && entry.index() >= base { entry.set_index(entry.index() + shift); }
            }
        }
        Ok(())
    }

        // append skeleton rows for the new knife models right after the original rows, the same way
        // nSkinz does: the row has to be in the initial table creation message
    fn insert_string_table_entries(&mut self, _: &Context, table: &str, next: i32) -> Vec<StringTableEntryUpdate> {
        if table != ANIM_TABLE || self.anim_base.is_some() { return Vec::new(); }
        self.anim_base = Some(next);
        let value = self.anim_knife_value.clone().unwrap_or_else(|| KNIFE_SKELETON_VALUE.to_vec());
        if let Some(key) = self.plan.knife.and_then(|k| knife_skeleton_key(k.def)) {
            if self.anim_keys.insert(key.clone()) { self.anim_inserted.push((key, value)); }
        }
        self.anim_inserted.iter().enumerate()
            .map(|(i, (k, v))| StringTableEntryUpdate::new_inserted(next + i as i32, k.clone(), v.clone()))
            .collect()
    }

        // full table snapshots (used for seeking): same rows at the same position
    fn rewrite_demo_string_tables(&mut self, _: &Context, _: u32, msg: &mut CDemoStringTables) -> Result<MessageRewrite, ParserError> {
        let Some(base) = self.anim_base else { return Ok(MessageRewrite::Keep) };
        if self.anim_inserted.is_empty() { return Ok(MessageRewrite::Keep); }
        let mut changed = false;
        for t in msg.tables.iter_mut().filter(|t| t.table_name() == ANIM_TABLE) {
            let have: HashSet<String> = t.items.iter().filter_map(|i| i.str.clone()).collect();
            let at = (base as usize).min(t.items.len());
            let rows: Vec<_> = self.anim_inserted.iter().filter(|(k, _)| !have.contains(k))
                .map(|(k, v)| ItemsT { str: Some(k.clone()), data: Some(v.clone()) })
                .collect();
            if rows.is_empty() { continue; }
            t.items.splice(at..at, rows);
            changed = true;
        }
        Ok(if changed { MessageRewrite::Rewrite } else { MessageRewrite::Keep })
    }
        // packet fields aren't parsed yet at this step, so filter by class only
    fn should_rewrite_entity(&mut self, _: &Context, _: EntityEvents, e: &Entity) -> bool {
        let c = e.class().name();
        is_weapon(c) || c == "CCSPlayerPawn" || (self.no_end && c == RULES)
    }
        // fields of the current packet (item ID and controller included) are in the state by now
    fn replace_entity_field(&mut self, ctx: &Context, _: EntityEvents, e: &Entity, name: &str, v: &FieldValue) -> Option<FieldValue> {
        // The class baseline is what every object of the class starts with, a new knife in it would go to other players too.
        // What an item takes from it is added to the item itself, see add_entity_fields
        if e.index() == 0 && e.handle() == 0 { return None; }
        let class = e.class().name();
        if class == RULES {
            if name != PHASE { return None; }
            if as_u32(v) != Some(PHASE_OVER) {
                self.phase = Some(v.clone());
                return None;
            }
            self.changed += self.phase.is_some() as u32;
            return self.phase.clone();
        }
        if class == "CCSPlayerPawn" && name == LEFT_HANDED {
            let turned = self.right_hand && matches!(v, FieldValue::Boolean(true)) && self.is_player_pawn(ctx, e);
            self.changed += turned as u32;
            return turned.then_some(FieldValue::Boolean(false));
        }
        if class == "CCSPlayerPawn" && name == MODEL_FIELD {
            let model = self.pawn_model(ctx, e, as_u64(v)?)?;
            self.changed += 1;
            return Some(FieldValue::Unsigned64(model));
        }
        let out = if class == "CCSPlayerPawn" {
            let g = self.plan.gloves?;
            let rest = name.strip_prefix(GLOVE_ATTRS)?;
            // skin only for the same glove model and only on the player's pawn
            if prop_u32(e, GLOVE_DEF)? as u16 != g.def || !self.is_player_pawn(ctx, e) { return None; }
            Self::finish_field(e, GLOVE_ATTRS, rest, &g.finish)
        } else {
            let (is_def, is_model, is_sub, rest) = (name == ITEM_DEF, name == MODEL_FIELD, name == SUBCLASS_FIELD, name.strip_prefix(ITEM_ATTRS));
            if !is_def && !is_model && !is_sub && rest.is_none() { return None; }
            let (orig, swap, f) = self.weapon_target(e)?;
            if swap.is_none() && f.is_none() { return None; }
            if !self.is_mine(e) { return None; }
            if is_def {
                if swap.is_some() { self.orig_def.insert(e.handle(), orig); }
                swap.map(FieldValue::Unsigned16)
            }
            else if is_model { swap.and_then(knife_model_hash).map(FieldValue::Unsigned64) }
            else if is_sub { swap.and_then(subclass_token).map(FieldValue::Unsigned32) }
            else { Self::finish_field(e, ITEM_ATTRS, rest?, f.as_ref()?) }
        };
        if out.is_some() { self.changed += 1; }
        out
    }

        // Fields the update doesn't carry. Stock items have no skin attributes: add them. And a
        // value equal to the class baseline isn't sent at all (the T knife's index, model and
        // subclass match the CKnife baseline), so the swap adds those too. The replacements above
        // already ran: a knife whose index came in this update holds the new one, orig_def the old.
    fn add_entity_fields(&mut self, ctx: &Context, _: EntityEvents, e: &Entity) -> Vec<(String, FieldValue)> {
        let baseline = e.index() == 0 && e.handle() == 0;
        let class = e.class().name();
        let out = if baseline {
            Vec::new()
        } else if class == "CCSPlayerPawn" {
            let mut out = self.glove_fields(ctx, e);
            self.dress_fields(ctx, e, &mut out);
            out
        } else if is_weapon(class) {
            self.weapon_fields(e)
        } else {
            Vec::new()
        };
        if !out.is_empty() { self.changed += 1; }
        out
    }
}

impl Painter {
    fn weapon_fields(&mut self, e: &Entity) -> Vec<(String, FieldValue)> {
        let Some((orig, swap, f)) = self.weapon_target(e) else { return Vec::new() };
        if !self.is_mine(e) { return Vec::new(); }
        let mut out = Vec::new();
        if let Some(d) = swap {
            let mut want = vec![(ITEM_DEF, FieldValue::Unsigned16(d))];
            if let Some(t) = subclass_token(d) { want.push((SUBCLASS_FIELD, FieldValue::Unsigned32(t))); }
            if let Some(h) = knife_model_hash(d) { want.push((MODEL_FIELD, FieldValue::Unsigned64(h))); }
            for (name, v) in want {
                if e.get_property(name).ok() != Some(&v) { out.push((name.to_string(), v)); }
            }
            if !out.is_empty() { self.orig_def.insert(e.handle(), orig); }
        }
        if let Some(f) = f {
            let attrs = finish_fields(e, ITEM_ATTRS, &f);
            if !attrs.is_empty() { out.extend(self.econ_fields(e, "m_AttributeManager.m_Item.", is_knife(e.class().name()))); }
            out.extend(attrs);
            // the old way to set a skin (fallback fields), kept in step with the attributes
            let fallback = [
                ("m_nFallbackPaintKit", FieldValue::Signed32(f.paint as i32)),
                ("m_nFallbackSeed", FieldValue::Signed32(f.seed as i32)),
                ("m_flFallbackWear", FieldValue::Float(f.wear)),
            ];
            for (name, v) in fallback {
                if e.get_property(name).is_ok_and(|cur| *cur != v) { out.push((name.to_string(), v)); }
            }
            out.extend(legacy_body_fields(e, f.paint));
        }
        out
    }

    // Gloves live on the pawn. Default gloves are an empty item (index 0, not initialized, ID 0):
    // it becomes the picked gloves, and the change counter makes the client put them on.
    // The agent model also has a gloves bodygroup: choice 1 hides the default gloves, and the
    // client draws the econ gloves (first person too) only with it.
    fn glove_fields(&mut self, ctx: &Context, e: &Entity) -> Vec<(String, FieldValue)> {
        let Some(g) = self.plan.gloves else { return Vec::new() };
        if !self.is_player_pawn(ctx, e) { return Vec::new(); }
        let mut out = Vec::new();
        if prop_u32(e, GLOVE_DEF) != Some(g.def as u32) {
            out.push((GLOVE_DEF.to_string(), FieldValue::Unsigned16(g.def)));
            out.push(("m_EconGloves.m_iEntityLevel".into(), FieldValue::Unsigned32(1)));
            out.push(("m_EconGloves.m_bInitialized".into(), FieldValue::Boolean(true)));
        }
        let attrs = finish_fields(e, GLOVE_ATTRS, &g.finish);
        if !out.is_empty() || !attrs.is_empty() { out.extend(self.econ_fields(e, "m_EconGloves.", true)); }
        out.extend(attrs);
        if !out.is_empty() {
            let n = prop_u32(e, GLOVES_CHANGED).unwrap_or(0) as u8;
            out.push((GLOVES_CHANGED.to_string(), FieldValue::Unsigned8(n.wrapping_add(1))));
        }
        // the server keeps sending the mesh mask with the default gloves (on every model change
        // and whenever another bodygroup changes), so it's corrected on every update
        if let Ok(FieldValue::Unsigned64(mask)) = e.get_property(MESH_MASK) {
            let (mask, (bodygroup, default_mesh)) = (*mask, glove_bodygroup(*mask));
            if mask & default_mesh != 0 {
                out.push((MESH_MASK.to_string(), FieldValue::Unsigned64(mask & !default_mesh | default_mesh << 1)));
            }
            if prop_u32(e, bodygroup) == Some(0) {
                out.push((bodygroup.to_string(), FieldValue::Signed32(1)));
            }
        }
        out
    }

    // An item with item ID 0 is a base item for the client: it draws the default look and
    // ignores the paint attributes. Stock items get an ID, the player as owner and, for knives
    // and gloves, the ★ quality, like skin plugins on community servers do.
    fn econ_fields(&self, e: &Entity, item: &str, star: bool) -> Vec<(String, FieldValue)> {
        let id = (prop_u32(e, &format!("{item}m_iItemIDHigh")), prop_u32(e, &format!("{item}m_iItemIDLow")));
        if !matches!(id, (Some(0) | None, Some(0) | None)) { return Vec::new(); }
        let mut out = vec![
            (format!("{item}m_iItemIDHigh"), FieldValue::Unsigned32(0)),
            (format!("{item}m_iItemIDLow"), FieldValue::Unsigned32(FAKE_ITEM_ID)),
            (format!("{item}m_iAccountID"), FieldValue::Unsigned32((self.steamid.wrapping_sub(STEAM64_BASE)) as u32)),
        ];
        if star { out.push((format!("{item}m_iEntityQuality"), FieldValue::Signed32(3))); }
        out
    }
}

// Writes a copy of the demo with swapped skins and what the recording needs (see Rewrite)
pub fn rewrite_demo(input: String, output: String, r: Rewrite) -> Result<Rewritten, String> {
    let Rewrite { steamid, ranges, plan, no_end, seeks, right_hand, original, over, dress } = r;
    let steamid: u64 = steamid.parse().map_err(|_| t!("invalid steamid"))?;
    big_stack(move || {
    // pass 1: which weapon instances the player actually held in the clips
        let scan = if plan.is_some() { run_scan(original.as_ref().unwrap_or(&input), steamid, ranges)? } else { Scanner::default() };
        if let Some(dir) = std::path::Path::new(&output).parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
    // pass 2: rewrite
        let input = BufReader::new(File::open(&input).map_err(|e| e.to_string())?);
        let out = BufWriter::new(File::create(&output).map_err(|e| e.to_string())?);
        let mut writer = DemoWriter::from_reader(input, out).map_err(|e| e.to_string())?;
        let p = writer.register_rewriter::<Painter>();
        {
            let mut p = p.borrow_mut();
            p.steamid = steamid;
            p.plan = plan.unwrap_or_default();
            p.no_end = no_end;
            p.seeks = seeks;
            p.right_hand = right_hand;
            p.over = over;
            p.dress = dress;
            p.weapon_ids = scan.weapon_ids;
        }
        writer.run().map_err(|e| e.to_string())?;
        let p = p.borrow();
        Ok(Rewritten { changed: p.changed, over: p.over, left: p.left })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const DEMO: &str = "C:/Program Files (x86)/Steam/steamapps/common/Counter-Strike Global Offensive/game/csgo/replays/1-400c4463-8b99-475b-b8c3-099dce1fa881-1-1.dem";
    const PLAYER: u64 = 76561199865595878;

    // m_nSubclassID of real knives in a FACEIT demo
    #[test]
    fn knife_subclass_tokens() {
        let real = [(42, 2923023425), (59, 609768950), (505, 3137574004), (509, 2663040531), (512, 3741287516), (515, 4104966097), (523, 3449872773)];
        for (def, token) in real {
            assert_eq!(subclass_token(def), Some(token), "knife {def}");
        }
    }

    /// HAND_DEMO=<dem of a left-handed player> HAND_PLAYER=<steamid> HAND_OUT=<dem to write>
    #[test]
    #[ignore]
    fn turns_the_hand() {
        let v = |k: &str| std::env::var(k).unwrap();
        let r = Rewrite { steamid: v("HAND_PLAYER"), right_hand: true, ..Default::default() };
        let n = rewrite_demo(v("HAND_DEMO"), v("HAND_OUT"), r).unwrap();
        println!("{n:?}");
        assert!(n.changed > 0);
    }

    #[derive(Default)]
    struct KnifeCheck {
        knives: Vec<(u16, Option<Finish>)>,
        models: HashSet<(u64, u32)>,
        ids: HashSet<u32>,
    }
    impl Observer for KnifeCheck {
        fn interests(&self) -> Interests {
            Interests::TICK_END | Interests::ENTITY_STATE
        }
        fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
            if ctx.tick() % 256 != 0 { return Ok(()); }
            let Some(pi) = pawn_index(ctx, PLAYER) else { return Ok(()) };
            let Ok(pawn) = ctx.entities().get_by_index(pi as usize) else { return Ok(()) };
            for i in 0..16 {
                let Some(h) = prop_u32(pawn, &format!("m_pWeaponServices.m_hMyWeapons.{i:04}")) else { break };
                let Ok(w) = ctx.entities().get_by_index((h & HANDLE_INDEX) as usize) else { continue };
                if let Some(item) = item_of(w).filter(|_| is_knife(w.class().name())) {
                    self.knives.push((item.def, item.finish));
                    // the client ignores the paint of an item with ID 0
                    self.ids.insert(prop_u32(w, "m_AttributeManager.m_Item.m_iItemIDLow").unwrap_or(0));
                    let model = w.get_property(MODEL_FIELD).ok().and_then(|v| if let FieldValue::Unsigned64(m) = v { Some(*m) } else { None });
                    self.models.insert((model.unwrap_or(0), prop_u32(w, SUBCLASS_FIELD).unwrap_or(0)));
                }
            }
            Ok(())
        }
    }

    // The player's knife in this demo is the stock one, without any skin attributes:
    // after the rewrite it has to be an M9 with paint, seed and wear added.
    #[test]
    fn stock_knife_gets_finish() {
        if !std::path::Path::new(DEMO).exists() {
            eprintln!("skipped: no test demo at {DEMO}");
            return;
        }
        let out = std::env::temp_dir().join("fraglight_knife_test.dem");
        let out_s = out.to_string_lossy().to_string();
        let finish = Finish { paint: 418, seed: 1, wear: 0.025 };
        let plan = Plan { knife: Some(KnifePlan { def: 508, finish: Some(finish) }), ..Default::default() };
        let changed = rewrite_demo(DEMO.into(), out_s.clone(), Rewrite { steamid: PLAYER.to_string(), ranges: vec![(0, u32::MAX)], plan: Some(plan), ..Default::default() }).unwrap().changed;
        assert!(changed > 0);

        let (before, _, _) = big_stack(|| Ok(parse_knives(DEMO))).unwrap();
        assert!(!before.is_empty() && before.iter().all(|(_, f)| f.is_none()), "test demo should have a stock knife");
        let (after, models, ids) = big_stack(move || Ok(parse_knives(&out_s))).unwrap();
        assert!(!ids.contains(&0), "a knife kept item ID 0");
        // the T knife's index and model equal the CKnife baseline and aren't sent: added too
        assert_eq!(models, HashSet::from([(knife_model_hash(508).unwrap(), subclass_token(508).unwrap())]));
        let _ = std::fs::remove_file(&out);
        assert_eq!(after.len(), before.len());
        for (def, f) in after {
            assert_eq!(def, 508);
            let f = f.expect("knife has no finish after the rewrite");
            assert_eq!((f.paint, f.seed), (418, 1));
            assert!((f.wear - 0.025).abs() < 1e-6);
        }
    }

    fn parse_knives(path: &str) -> (Vec<(u16, Option<Finish>)>, HashSet<(u64, u32)>, HashSet<u32>) {
        let mut parser = Parser::from_reader(BufReader::new(File::open(path).unwrap())).unwrap();
        let k = parser.register_observer::<KnifeCheck>();
        parser.run_to_end().unwrap();
        let k = std::mem::take(&mut *k.borrow_mut());
        (k.knives, k.models, k.ids)
    }

    #[derive(Default)]
    struct GloveCheck {
        // (index, finish, item ID low, initialized, mesh mask, gloves bodygroup) of the player's gloves
        seen: Vec<(u16, Option<Finish>, u32, bool, u64, u32)>,
    }
    impl Observer for GloveCheck {
        fn interests(&self) -> Interests {
            Interests::TICK_END | Interests::ENTITY_STATE
        }
        fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
            if ctx.tick() % 512 != 0 { return Ok(()); }
            let Some(pi) = pawn_index(ctx, PLAYER) else { return Ok(()) };
            let Ok(p) = ctx.entities().get_by_index(pi as usize) else { return Ok(()) };
            let init = matches!(p.get_property("m_EconGloves.m_bInitialized"), Ok(FieldValue::Boolean(true)));
            let mask = match p.get_property(MESH_MASK) { Ok(FieldValue::Unsigned64(m)) => *m, _ => 0 };
            self.seen.push((
                prop_u32(p, GLOVE_DEF).unwrap_or(0) as u16,
                read_finish(p, GLOVE_ATTRS),
                prop_u32(p, "m_EconGloves.m_iItemIDLow").unwrap_or(0),
                init,
                mask,
                prop_u32(p, glove_bodygroup(mask).0).unwrap_or(0),
            ));
            Ok(())
        }
    }

    // The player wears default gloves (an empty item): after the rewrite they are Sport Gloves
    // with a finish, a real item ID and the bodygroup that hides the default gloves.
    #[test]
    fn stock_gloves_get_skin() {
        if !std::path::Path::new(DEMO).exists() {
            eprintln!("skipped: no test demo at {DEMO}");
            return;
        }
        let out = std::env::temp_dir().join("fraglight_gloves_test.dem");
        let out_s = out.to_string_lossy().to_string();
        let finish = Finish { paint: 10048, seed: 1, wear: 0.1 };
        let plan = Plan { gloves: Some(GlovesPlan { def: 5030, finish }), ..Default::default() };
        rewrite_demo(DEMO.into(), out_s.clone(), Rewrite { steamid: PLAYER.to_string(), ranges: vec![(0, u32::MAX)], plan: Some(plan), ..Default::default() }).unwrap();
        let seen = big_stack(move || {
            let mut parser = Parser::from_reader(BufReader::new(File::open(&out_s).unwrap())).unwrap();
            let g = parser.register_observer::<GloveCheck>();
            parser.run_to_end().unwrap();
            let seen = std::mem::take(&mut g.borrow_mut().seen);
            Ok(seen)
        })
        .unwrap();
        let _ = std::fs::remove_file(&out);
        assert!(!seen.is_empty());
        for (def, f, id, init, mask, bodygroup) in seen {
            assert_eq!(def, 5030);
            let f = f.expect("gloves have no finish after the rewrite");
            assert_eq!((f.paint, f.seed), (10048, 1));
            assert!(id != 0 && init);
            assert_eq!(mask & glove_bodygroup(mask).1, 0, "default gloves mesh still on: mask {mask}");
            assert_eq!(bodygroup, 1, "mask {mask}");
        }
    }


    #[derive(Default)]
    struct BodyCheck {
        // (paint, mesh mask, bodygroup 0) of the player's weapon in hand
        seen: Vec<(u32, u64, u32)>,
    }
    impl Observer for BodyCheck {
        fn interests(&self) -> Interests {
            Interests::TICK_END | Interests::ENTITY_STATE
        }
        fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
            if ctx.tick() % 256 != 0 { return Ok(()); }
            let Some(pi) = pawn_index(ctx, PLAYER) else { return Ok(()) };
            let Ok(p) = ctx.entities().get_by_index(pi as usize) else { return Ok(()) };
            let Some(wh) = prop_u32(p, "m_pWeaponServices.m_hActiveWeapon") else { return Ok(()) };
            let Ok(w) = ctx.entities().get_by_index((wh & HANDLE_INDEX) as usize) else { return Ok(()) };
            if is_knife(w.class().name()) { return Ok(()); }
            let Some(f) = read_finish(w, ITEM_ATTRS) else { return Ok(()) };
            let mask = match w.get_property(MESH_MASK) { Ok(FieldValue::Unsigned64(m)) => *m, _ => 0 };
            self.seen.push((f.paint, mask, prop_u32(w, BODYGROUP_0).unwrap_or(9)));
            Ok(())
        }
    }

    // Old skins are drawn on the legacy body of the weapon model, new ones on the CS2 body:
    // the swapped skin brings its body along, both ways (the player's Glock is the legacy Moonrise).
    #[test]
    fn swapped_skin_picks_its_body() {
        if !std::path::Path::new(DEMO).exists() {
            eprintln!("skipped: no test demo at {DEMO}");
            return;
        }
        let out = std::env::temp_dir().join("fraglight_body_test.dem");
        let out_s = out.to_string_lossy().to_string();
        let fin = |paint| Finish { paint, seed: 1, wear: 0.05 };
        // Glock: legacy -> CS2 body; AK-47, AWP, M4A1-S, USP-S, Deagle: -> legacy body
        let weapons = [("4", 1208), ("7", 836), ("9", 344), ("60", 1130), ("61", 1040), ("1", 1006)]
            .into_iter()
            .map(|(d, p)| (d.to_string(), fin(p)))
            .collect();
        let plan = Plan { weapons, ..Default::default() };
        rewrite_demo(DEMO.into(), out_s.clone(), Rewrite { steamid: PLAYER.to_string(), ranges: vec![(0, u32::MAX)], plan: Some(plan), ..Default::default() }).unwrap();
        let seen = big_stack(move || {
            let mut parser = Parser::from_reader(BufReader::new(File::open(&out_s).unwrap())).unwrap();
            let b = parser.register_observer::<BodyCheck>();
            parser.run_to_end().unwrap();
            let seen = std::mem::take(&mut b.borrow_mut().seen);
            Ok(seen)
        })
        .unwrap();
        let _ = std::fs::remove_file(&out);
        let legacy = |p: u32| crate::skins_legacy::LEGACY_PAINTS.binary_search(&(p as u16)).is_ok();
        assert!(seen.iter().any(|s| s.0 == 1208), "no swapped Glock seen");
        assert!(seen.iter().any(|s| s.0 != 1208 && [836, 344, 1130, 1040, 1006].contains(&s.0)), "no swapped legacy skin seen");
        // only the swapped ones: the game itself leaves a few old skins on the CS2 body
        for (paint, mask, body) in seen.into_iter().filter(|s| [1208, 836, 344, 1130, 1040, 1006].contains(&s.0)) {
            let want = legacy(paint) as u32;
            assert_eq!(body, want, "paint {paint}");
            assert_eq!(mask & 3, 1 << want, "paint {paint}: mask {mask}");
        }
    }


    #[test]
    fn snapshots_of_the_round_are_dropped() {
        let d = |t| drops_full_packet(&[132560], t);
        assert!(d(130561) && d(126721) && d(132560));
        assert!(!d(119041) && !d(132561) && !d(134401));
        assert!(!drops_full_packet(&[], 130561));
    }

    // Which knives every player had
    #[derive(Default)]
    struct Knives { seen: HashMap<u64, HashSet<u16>> }
    impl Observer for Knives {
        fn interests(&self) -> Interests {
            Interests::TICK_END | Interests::ENTITY_STATE
        }
        fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
            if ctx.tick() % 1024 != 0 { return Ok(()); }
            let ids: Vec<u64> = ctx.entities().iter().filter(|e| e.class().name() == "CCSPlayerController")
                .filter_map(|e| if let Ok(FieldValue::Unsigned64(id)) = e.get_property("m_steamID") { Some(*id) } else { None }).filter(|id| *id > 0).collect();
            for id in ids {
                let Some(pi) = pawn_index(ctx, id) else { continue };
                let Ok(pawn) = ctx.entities().get_by_index(pi as usize) else { continue };
                for i in 0..16 {
                    let Some(h) = prop_u32(pawn, &format!("m_pWeaponServices.m_hMyWeapons.{i:04}")) else { break };
                    let Some(w) = weapon_at(ctx, h) else { continue };
                    if is_knife(w.class().name()) { self.seen.entry(id).or_default().extend(prop_u32(w, ITEM_DEF).map(|d| d as u16)); }
                }
            }
            Ok(())
        }
    }

    // One copy for two players: the second goes on top of the first, everyone else keeps their knives
    #[test]
    #[ignore]
    fn two_players_in_one_copy() {
        let knives = |p: String| big_stack(move || {
            let mut parser = Parser::from_reader(BufReader::new(File::open(&p).unwrap())).map_err(|e| e.to_string())?;
            let o = parser.register_observer::<Knives>();
            parser.run_to_end().map_err(|e| e.to_string())?;
            let v = std::mem::take(&mut o.borrow_mut().seen);
            Ok(v)
        }).unwrap();
        let before = knives(DEMO.into());
        let alone = |id: u64| std::thread::spawn(move || {
            let out = std::env::temp_dir().join("fraglight_two_alone.dem").to_string_lossy().to_string();
            let r = rewrite_demo(DEMO.into(), out.clone(), Rewrite { steamid: id.to_string(), no_end: true, ..Default::default() }).unwrap();
            let _ = std::fs::remove_file(&out);
            r
        });
        let other = *before.keys().filter(|id| **id != PLAYER).min().unwrap();
        let alone = alone(other);
        let tmp = |n: &str| std::env::temp_dir().join(n).to_string_lossy().to_string();
        let (one, two) = (tmp("fraglight_two_1.dem"), tmp("fraglight_two_2.dem"));
        let plan = |def| Some(Plan { knife: Some(KnifePlan { def, finish: Some(Finish { paint: 418, seed: 1, wear: 0.025 }) }), ..Default::default() });
        let of = |id: u64, def| Rewrite { steamid: id.to_string(), ranges: vec![(0, u32::MAX)], plan: plan(def), no_end: true, original: Some(DEMO.into()), ..Default::default() };
        let a = rewrite_demo(DEMO.into(), one.clone(), of(PLAYER, 508)).unwrap();
        let b = rewrite_demo(one.clone(), two.clone(), Rewrite { over: a.over, ..of(other, 515) }).unwrap();
        println!("{a:?} {b:?}");
        let after = knives(two.clone());
        let _ = (std::fs::remove_file(&one), std::fs::remove_file(&two));
        assert_eq!(after[&PLAYER], HashSet::from([508]));
        assert_eq!(after[&other], HashSet::from([515]));
        for (id, k) in before.iter().filter(|(id, _)| **id != PLAYER && **id != other) {
            assert_eq!(&after[id], k, "{id}");
        }
        // the second pass knows where the match ended, though that message is already gone
        let alone = alone.join().unwrap();
        println!("{alone:?}");
        assert!(a.over.is_some());
        assert_eq!((b.over, b.left), (alone.over, alone.left));
    }

    #[test]
    fn parts_of_an_agent_in_another_order() {
        // CT: plain and bought agents with the same things on, a T agent on the CT side, and nothing twice
        for (from, to) in [(0b0101, 0b0101), (0b01_0001, 0b0101), (0b10_0001, 0b0110), (0b01_0010, 0b1001), (0b0001, 0b0101), (0b1010, 0b1010)] {
            assert_eq!(mask_for(1, from).unwrap().0, to, "{from:b}");
        }
        assert_eq!(mask_for(1, 0b10_0010).unwrap(), (0b1010, vec![1, 1]));
        assert_eq!(mask_for(0, 0b10_0010).unwrap(), (0b10, vec![1]));
        assert_eq!(mask_for(0, 0b0101).unwrap(), (0b01, vec![0]));
        assert_eq!(mask_for(0, 0), None);
    }

    // Who wears what: everything that goes against the order, and how many pawns were looked at
    #[derive(Default)]
    struct Worn { dress: Dress, owner: HashMap<u32, u64>, wrong: std::collections::BTreeMap<String, u32>, seen: HashMap<u64, u32> }
    impl Observer for Worn {
        fn interests(&self) -> Interests {
            Interests::TICK_END | Interests::ENTITY_STATE
        }
        fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
            for p in ctx.entities().iter().filter(|e| e.class().name() == "CCSPlayerPawn") {
                if let Some(id) = pawn_steamid(ctx, p) { self.owner.insert(p.handle(), id); }
                let (Some(&id), Some(team @ 2..=3)) = (self.owner.get(&p.handle()), prop_u32(p, "m_iTeamNum")) else { continue };
                let (Some(model @ 1..), Some(mask @ 1..)) = (p.get_property(MODEL_FIELD).ok().and_then(as_u64), p.get_property(MESH_MASK).ok().and_then(as_u64)) else { continue };
                let side = team as usize - 2;
                let want = self.dress.who.get(&id).map(|&l| self.dress.models[l]);
                *self.seen.entry(model).or_default() += 1;
                let bad = if want.map_or(id != 0 && self.dress.ours(model), |w| model != w[side]) { "model" }
                    else if let Some(s) = self.dress.side(model) {
                        if mask_for(s, mask).map(|m| m.0) != Some(mask) { "mask" } else { continue }
                    } else { continue };
                *self.wrong.entry(format!("{bad} {id} {team} {mask:b}")).or_default() += 1;
            }
            Ok(())
        }
    }

    // CLIPFORGE_TEST_DEMO=<dem>, CLIPFORGE_TEST_WHO=<steamid>,..., CLIPFORGE_TEST_LOOK=<one for all>: these wear our models all the match, dead or alive.
    // CLIPFORGE_TEST_OUT=<copy to keep>
    #[test]
    #[ignore]
    fn other_models_stay_on() {
        let demo = std::env::var("CLIPFORGE_TEST_DEMO").unwrap();
        let who: Vec<u64> = std::env::var("CLIPFORGE_TEST_WHO").unwrap().split(',').map(|i| i.parse().unwrap()).collect();
        let dress = crate::rec::actors::dress(&crate::settings::load().paths.cs2, &who, std::env::var("CLIPFORGE_TEST_LOOK").as_deref().unwrap_or(crate::rec::actors::MIX)).unwrap();
        let keep = std::env::var("CLIPFORGE_TEST_OUT").ok();
        let out = keep.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("fraglight_models_{}.dem", who.len())).to_string_lossy().to_string());
        rewrite_demo(demo, out.clone(), Rewrite { steamid: who[0].to_string(), dress: Some(dress.clone()), ..Default::default() }).unwrap();
        let (path, d) = (out.clone(), dress.clone());
        let (wrong, seen) = big_stack(move || {
            let mut parser = Parser::from_reader(BufReader::new(File::open(&path).unwrap())).map_err(|e| e.to_string())?;
            let o = parser.register_observer::<Worn>();
            o.borrow_mut().dress = d;
            parser.run_to_end().map_err(|e| e.to_string())?;
            let mut o = o.borrow_mut();
            Ok((std::mem::take(&mut o.wrong), std::mem::take(&mut o.seen)))
        }).unwrap();
        if keep.is_none() { let _ = std::fs::remove_file(&out); }
        println!("{} models, ours {:?}", seen.len(), dress.models.iter().map(|m| m.map(|m| seen.get(&m))).collect::<Vec<_>>());
        assert!(dress.who.values().flat_map(|&l| &dress.models[l]).all(|m| seen.contains_key(m)));
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    // The phases of a match in a demo
    #[derive(Default)]
    struct Ending { phases: Vec<u32> }
    impl Observer for Ending {
        fn interests(&self) -> Interests {
            Interests::TICK_END | Interests::ENTITY_STATE
        }
        fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
            if let Some(p) = ctx.entities().iter().find(|e| e.class().name() == RULES).and_then(|e| prop_u32(e, PHASE)) {
                if self.phases.last() != Some(&p) { self.phases.push(p); }
            }
            Ok(())
        }
    }

    // CLIPFORGE_TEST_DEMO=<dem of a finished match>, CLIPFORGE_TEST_OUT=<copy to keep>
    #[test]
    #[ignore]
    fn end_of_match_is_left_out() {
        let (src, out) = (std::env::var("CLIPFORGE_TEST_DEMO").unwrap(), std::env::var("CLIPFORGE_TEST_OUT").unwrap());
        let t = std::time::Instant::now();
        let n = rewrite_demo(src.clone(), out.clone(), Rewrite {
            steamid: std::env::var("CLIPFORGE_TEST_PLAYER").unwrap(), no_end: true,
            seeks: std::env::var("CLIPFORGE_TEST_SEEK").unwrap().split(',').map(|x| x.parse().unwrap()).collect(),
            ..Default::default()
        }).unwrap();
        println!("{n:?} in {:?}", t.elapsed());
        let phases = |p: String| big_stack(move || {
            let mut parser = Parser::from_reader(BufReader::new(File::open(&p).unwrap())).map_err(|e| e.to_string())?;
            let o = parser.register_observer::<Ending>();
            parser.run_to_end().map_err(|e| e.to_string())?;
            let v = o.borrow().phases.clone();
            Ok(v)
        }).unwrap();
        let (a, b) = (phases(src), phases(out));
        println!("{a:?} -> {b:?}");
        assert!(a.contains(&PHASE_OVER) && !b.contains(&PHASE_OVER));
        assert_eq!(a[..a.len() - 1], b[..]);
    }

    // (class, item, skin, model, subclass) of the weapons every player had, and what they held (tick, player, item)
    type Had = HashMap<u64, BTreeSet<(String, u16, Option<u32>, u64, u32)>>;
    #[derive(Default)]
    struct Weapons { had: Had, held: Vec<(u32, u64, u16)> }
    impl Observer for Weapons {
        fn interests(&self) -> Interests {
            Interests::TICK_END | Interests::ENTITY_STATE
        }
        fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
            if ctx.tick() % 32 != 0 { return Ok(()); }
            let ids: Vec<u64> = ctx.entities().iter().filter(|e| e.class().name() == "CCSPlayerController")
                .filter_map(|e| if let Ok(FieldValue::Unsigned64(id)) = e.get_property("m_steamID") { Some(*id) } else { None }).filter(|id| *id > 0).collect();
            for id in ids {
                let Some(pawn) = pawn_index(ctx, id).and_then(|i| ctx.entities().get_by_index(i as usize).ok()) else { continue };
                if let Some(i) = prop_u32(pawn, "m_pWeaponServices.m_hActiveWeapon").and_then(|h| weapon_at(ctx, h)).and_then(item_of) { self.held.push((ctx.tick(), id, i.def)); }
                for i in 0..16 {
                    let Some(h) = prop_u32(pawn, &format!("m_pWeaponServices.m_hMyWeapons.{i:04}")) else { break };
                    let Some(w) = weapon_at(ctx, h) else { continue };
                    let Some(item) = item_of(w) else { continue };
                    let model = match w.get_property(MODEL_FIELD) { Ok(FieldValue::Unsigned64(m)) => *m, _ => 0 };
                    self.had.entry(id).or_default().insert((item.class, item.def, item.finish.map(|f| f.paint), model, prop_u32(w, SUBCLASS_FIELD).unwrap_or(0)));
                }
            }
            Ok(())
        }
    }
    fn weapons(p: String) -> Weapons {
        big_stack(move || {
            let mut parser = Parser::from_reader(BufReader::new(File::open(&p).unwrap())).map_err(|e| e.to_string())?;
            let o = parser.register_observer::<Weapons>();
            parser.run_to_end().map_err(|e| e.to_string())?;
            let w = std::mem::take(&mut *o.borrow_mut());
            Ok(w)
        }).unwrap()
    }

    // The first player is dead while the second one's new knife takes the place of a weapon the first had,
    // and the second one's knife is what the class of knives starts with. CLIPFORGE_TEST_SECOND=<steamid>
    #[test]
    #[ignore]
    fn a_new_knife_goes_only_to_its_player() {
        const TWO: &str = "C:/Program Files (x86)/Steam/steamapps/common/Counter-Strike Global Offensive/game/csgo/replays/1-f38e0bb4-a475-4806-a3a9-8770e3d7cc4e-1-1.dem";
        let second: u64 = std::env::var("CLIPFORGE_TEST_SECOND").expect("SteamID of the second player").parse().unwrap();
        let before = std::thread::spawn(|| weapons(TWO.into()));
        let runs = [PLAYER, second].map(|id| std::thread::spawn(move || {
            let out = std::env::temp_dir().join(format!("fraglight_own_{id}.dem")).to_string_lossy().to_string();
            let f = |paint| Finish { paint, seed: 1, wear: 0.0 };
            let plan = Plan { knife: Some(KnifePlan { def: 507, finish: Some(f(568)) }), weapons: [("7".into(), f(302))].into(), ..Default::default() };
            rewrite_demo(TWO.into(), out.clone(), Rewrite { steamid: id.to_string(), ranges: vec![(0, u32::MAX)], plan: Some(plan), ..Default::default() }).unwrap();
            let w = weapons(out.clone());
            let _ = std::fs::remove_file(&out);
            (id, w)
        }));
        let before = before.join().unwrap();
        if let Ok(id) = std::env::var("CLIPFORGE_TEST_HELD") {
            let id: u64 = id.parse().unwrap();
            println!("knife in hands: {:?}", before.held.iter().filter(|h| h.1 == id && h.2 >= 500).map(|h| h.0).collect::<Vec<_>>());
        }
        let knives = |h: &Had, id: u64| h[&id].iter().filter(|w| is_knife(&w.0)).cloned().collect::<Vec<_>>();
        for (id, after) in runs.map(|r| r.join().unwrap()) {
            let new = ("CKnife".to_string(), 507, Some(568), knife_model_hash(507).unwrap(), subclass_token(507).unwrap());
            assert_eq!(knives(&after.had, id), [new]);
            let ak: BTreeSet<_> = after.had[&id].iter().filter(|w| w.1 == 7).map(|w| w.2).collect();
            assert_eq!(ak, BTreeSet::from([Some(302)]));
            for other in before.had.keys().filter(|o| **o != id) {
                assert_eq!(knives(&after.had, *other), knives(&before.had, *other), "{other}");
            }
        }
    }
}
