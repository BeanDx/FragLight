// node csgo.cjs <demo> <steamid> <from tick> <to tick> <out dir>
// Data of one demo moment for the CS:GO tab (core/src/csgo). Ticks in the files count from <from>.
//   players.txt  index, steamid, team, 1 for the player the clip is about, name; that player comes first
//   frames.bin   header (magic, version, ticks, players), then 48 bytes per tick and player: position, velocity, pitch, yaw, flags, weapon, health, duck
//   weapons.txt  CS:GO entity classes that frames.bin points to
//   loadout.txt  skin of every weapon a player has: player, class, paint, seed, wear, StatTrak (-1 without), item index (the model of a knife)
//   events.txt   shots, hits, kills, reloads, looks at the weapon, grenades with their paths, planting and the bomb
//   before.bin   what crossed the map in this round before the clip: 28 bytes each, kind (0 standing, 1 ducked, 2 shot, 3 grenade), from, to
//   clip.txt     what the player's HUD shows: map, score, clock, armor; hand, money and zoom over time
//   cam.csv      the player's eyes at every frame of the clip, worked out from the demo
//   cs2.json     player slot, game time minus demo time, kills, crosshair code: for the CS2 recording
// Prints one JSON line: map, frames at 60 fps, ticks of the player's kills, tick of the player's death and of the scoreboard at the end of a half.
const fs = require("fs");
const path = require("path");
const P = require("@laihoe/demoparser2");

const [demo, pov, a, b, outdir] = process.argv.slice(2);
const FROM = +a, TO = +b, N = TO - FROM, RATE = 64;
const fail = (m) => { console.error(m); process.exit(1); };
if (!demo || !(N > 0) || !pov || !outdir) fail("usage: csgo.cjs <demo> <steamid> <from> <to> <out dir>");
fs.mkdirSync(outdir, { recursive: true });
const write = (n, d) => fs.writeFileSync(path.join(outdir, n), d);
const f1 = (v) => (+v).toFixed(2);

// item definition index -> CS:GO entity class
const CLS = { 1: 'deagle', 2: 'elite', 3: 'fiveseven', 4: 'glock', 7: 'ak47', 8: 'aug', 9: 'awp', 10: 'famas', 11: 'g3sg1', 13: 'galilar', 14: 'm249', 16: 'm4a1', 17: 'mac10', 19: 'p90', 23: 'mp5sd', 24: 'ump45', 25: 'xm1014', 26: 'bizon', 27: 'mag7', 28: 'negev', 29: 'sawedoff', 30: 'tec9', 31: 'taser', 32: 'hkp2000', 33: 'mp7', 34: 'mp9', 35: 'nova', 36: 'p250', 38: 'scar20', 39: 'sg556', 40: 'ssg08', 43: 'flashbang', 44: 'hegrenade', 45: 'smokegrenade', 46: 'molotov', 47: 'decoy', 48: 'incgrenade', 49: 'c4', 57: 'healthshot', 60: 'm4a1_silencer', 61: 'usp_silencer', 63: 'cz75a', 64: 'revolver' };
const knife = (team) => (team === 3 ? 'weapon_knife' : 'weapon_knife_t');
const isKnife = (d) => d === 42 || d === 59 || (d >= 500 && d < 600);
const cls = (def, team) => (isKnife(def) ? knife(team) : CLS[def] ? 'weapon_' + CLS[def] : null);
// weapon names in events: with or without the prefix, knives by model
const evCls = (w, team) => {
  w = String(w || '').replace(/^weapon_/, '');
  if (/knife|bayonet/.test(w)) return knife(team);
  return Object.values(CLS).includes(w) ? 'weapon_' + w : w || 'world';
};
// player_hurt names the base weapon (m4a1 for the M4A1-S): the weapon in hands decides
const VAR = { weapon_m4a1: 'weapon_m4a1_silencer', weapon_hkp2000: 'weapon_usp_silencer', weapon_p250: 'weapon_cz75a', weapon_deagle: 'weapon_revolver' };
const hurtCls = (e) => {
  const team = teamOf(e.attacker_steamid), w = evCls(e.weapon, team);
  const r = pl.get(String(e.attacker_steamid))?.r.get(e.tick - FROM);
  return VAR[w] && r && cls(r.item_def_idx, team) === VAR[w] ? VAR[w] : w;
};
const HIT = { generic: 0, head: 1, chest: 2, stomach: 3, left_arm: 4, right_arm: 5, left_leg: 6, right_leg: 7, neck: 8, gear: 10 };

// ---- ticks (one extra on both sides for velocities, and what the camera sees at the start: it is LAG ticks late)
const LAG = 2, DUCK = 'CCSPlayerPawn.CCSPlayer_MovementServices.m_flDuckViewOffset';
const LEFT = 'CCSPlayerPawn.m_bLeftHanded', FOV = 'CCSPlayerPawn.CCSPlayer_CameraServices.m_iFOV';
const PHASE = 'CCSGameRulesProxy.CCSGameRules.m_gamePhase';
const PROPS = ['X', 'Y', 'Z', 'pitch', 'yaw', 'is_alive', 'team_num', 'duck_amount', 'is_scoped', 'is_walking', 'is_in_reload', 'is_defusing', 'move_type', 'health', 'item_def_idx', 'CCSPlayerPawn.m_fFlags', 'inventory_as_ids',
  'game_time', 'balance', LEFT, FOV, DUCK, PHASE];
const ticks = []; for (let t = Math.max(0, FROM - LAG); t <= TO; t++) ticks.push(t);
const rows = P.parseTicks(demo, PROPS, ticks);
const pl = new Map();
for (const r of rows) {
  if (r.X == null || !r.steamid || String(r.steamid) === '0') continue;
  const id = String(r.steamid);
  if (!pl.has(id)) pl.set(id, { id, name: '', team: 0, r: new Map() });
  const p = pl.get(id);
  p.r.set(r.tick - FROM, r);
  if (r.name) p.name = String(r.name).replace(/[\t\r\n]/g, ' ');
  if (!p.team && (r.team_num === 2 || r.team_num === 3)) p.team = r.team_num;
}
const players = [...pl.values()].filter((p) => p.team).sort((x, y) => (y.id === pov) - (x.id === pov) || x.team - y.team);
if (players[0]?.id !== pov) fail('the player is not in this part of the demo');
const idx = new Map(players.map((p, i) => [p.id, i]));
const pi = (id) => (id != null && idx.has(String(id)) ? idx.get(String(id)) : -1);
const teamOf = (id) => players[pi(id)]?.team;
write('players.txt', players.map((p, i) => [i, p.id, p.team, p.id === pov ? 1 : 0, p.name].join('\t')).join('\n') + '\n');

const weapons = [], wi = (c) => { if (!c) return -1; let i = weapons.indexOf(c); if (i < 0) i = weapons.push(c) - 1; return i; };
const S = 48, buf = Buffer.alloc(16 + N * players.length * S);
buf.writeInt32LE(0x31524643, 0); buf.writeInt32LE(1, 4); buf.writeInt32LE(N, 8); buf.writeInt32LE(players.length, 12);
players.forEach((p, k) => {
  let last = [...p.r.values()][0];
  let duckOn = false;
  for (let i = 0; i < N; i++) {
    const r = p.r.get(i), o = 16 + (i * players.length + k) * S;
    const alive = !!(r && r.is_alive);
    if (alive) last = r; // a dead player stays where he was last alive
    const v = [0, 0, 0];
    if (alive) {
      const q0 = p.r.get(i - 1), q1 = p.r.get(i + 1);
      const A = q0 && q0.is_alive ? q0 : r, B = q1 && q1.is_alive ? q1 : r, dt = (B.tick - A.tick) / RATE;
      if (dt > 0) ['X', 'Y', 'Z'].forEach((c, j) => { v[j] = (B[c] - A[c]) / dt; });
    }
    [last.X, last.Y, last.Z, ...v, last.pitch, last.yaw].forEach((x, j) => buf.writeFloatLE(x || 0, o + j * 4));
    let fl = 0;
    if (alive) {
      const prev = p.r.get(i - 1)?.duck_amount ?? r.duck_amount;
      if (r.duck_amount < prev || !r.duck_amount) duckOn = false; else if (r.duck_amount > prev || r.duck_amount >= 1) duckOn = true;
      fl = 1 | (r['CCSPlayerPawn.m_fFlags'] & 1 ? 2 : 0) | (duckOn ? 4 : 0) | (r.is_scoped ? 8 : 0) | (r.is_walking ? 16 : 0)
        | (r.is_in_reload ? 32 : 0) | (r.is_defusing ? 64 : 0) | (+r.move_type === 9 ? 256 : 0);
    }
    buf.writeInt32LE(fl, o + 32);
    buf.writeInt32LE(alive ? wi(cls(r.item_def_idx, p.team)) : -1, o + 36);
    buf.writeInt32LE(alive ? r.health ?? 0 : 0, o + 40);
    buf.writeFloatLE(alive ? r.duck_amount || 0 : 0, o + 44);
  }
});

// ---- events
const ev = [], add = (tick, ...x) => ev.push([tick - FROM, ...x]);
const EVENTS = ['round_freeze_end', 'weapon_fire', 'player_hurt', 'player_death', 'weapon_reload', 'bomb_beginplant', 'bomb_abortplant', 'bomb_planted', 'bomb_defused', 'bomb_exploded',
  'smokegrenade_detonate', 'smokegrenade_expired', 'inferno_startburn', 'inferno_expire', 'flashbang_detonate', 'hegrenade_detonate', 'decoy_detonate', 'announce_phase_end'];
const all = Object.groupBy(P.parseEvents(demo, EVENTS, [], []), (e) => e.event_name);
const evs = (n) => all[n] || [];
const roundStart = Math.max(0, ...evs('round_freeze_end').map((e) => e.tick).filter((t) => t <= FROM));
const inR = (e) => e.tick >= FROM && e.tick < TO;
for (const e of evs('weapon_fire').filter(inR)) if (pi(e.user_steamid) >= 0) add(e.tick, 'shot', pi(e.user_steamid), evCls(e.weapon, teamOf(e.user_steamid)));
for (const e of evs('player_hurt').filter(inR)) add(e.tick, 'hurt', pi(e.attacker_steamid), pi(e.user_steamid), e.dmg_health ?? 0, e.dmg_armor ?? 0, HIT[e.hitgroup] ?? 0, hurtCls(e));
for (const e of evs('player_death').filter(inR)) add(e.tick, 'kill', pi(e.attacker_steamid), pi(e.user_steamid), pi(e.assister_steamid), evCls(e.weapon, teamOf(e.attacker_steamid)), +!!e.headshot, Number(e.penetrated) || 0, +!!e.thrusmoke, +!!e.noscope, +!!e.attackerblind);
for (const e of evs('weapon_reload').filter(inR)) if (pi(e.user_steamid) >= 0) add(e.tick, 'reload', pi(e.user_steamid));
// ---- what the player does with the weapon in hands: looks at it, draws it again, and what was going on when the clip starts
const DRAW = 11, RELOAD = 800, LOOK = 1000; // m_iWeaponGameplayAnimState
const ACTIVE = 'CCSPlayerPawn.CCSPlayer_WeaponServices.m_hActiveWeapon';
const hands = () => {
  const span = []; for (let t = FROM; t < TO; t++) span.push(t);
  try {
    return P.parseTicks(demo, ['m_iWeaponGameplayAnimState', 'm_flWeaponGameplayAnimStateTimestamp', 'm_nDeployTick', 'm_bInspectShouldLoop', ACTIVE, 'item_def_idx', 'is_alive', 'game_time'], span)
      .filter((r) => String(r.steamid) === pov && r.is_alive);
  } catch { return []; } // demos of older versions of the game
};
let was = null, hold = false;
for (const r of hands()) {
  const state = r.m_iWeaponGameplayAnimState, since = r.m_flWeaponGameplayAnimStateTimestamp;
  if (state == null) break;
  const anew = !was || state !== was.m_iWeaponGameplayAnimState || since !== was.m_flWeaponGameplayAnimStateTimestamp;
  // the first one may have begun before the clip; the replay runs a few seconds ahead of it
  const at = was ? r.tick : r.tick + Math.max(-240, Math.round((since - r.game_time) * RATE));
  // several draws and looks of a weapon: CS2 picks one by this number
  const pick = Math.trunc(since * RATE + 0.5) + ((r[ACTIVE] ?? 0) & 0x3fff);
  if (hold && (state !== LOOK || anew || !r.m_bInspectShouldLoop)) { add(r.tick, 'unlook', 0); hold = false; }
  if (state === LOOK && anew) { hold = !!r.m_bInspectShouldLoop; add(at, 'look', 0, +hold, pick); }
  // 1: the weapon is the one he held already
  if (state === DRAW && anew) add(at, 'draw', 0, +(was ? r.item_def_idx === was.item_def_idx && r.m_nDeployTick !== was.m_nDeployTick : at < r.tick), pick);
  if (state === RELOAD && !was && at < r.tick) add(at, 'reload', 0);
  was = r;
}
// planting has no property of its own: from begin to plant / abort
const plant = evs('bomb_beginplant').filter((e) => e.tick < TO && e.tick >= roundStart);
const plantEnd = [...evs('bomb_planted'), ...evs('bomb_abortplant'), ...evs('player_death')].sort((x, y) => x.tick - y.tick);
for (const e of plant) {
  const k = pi(e.user_steamid); if (k < 0) continue;
  const end = plantEnd.find((x) => x.tick > e.tick && String(x.user_steamid) === String(e.user_steamid))?.tick ?? e.tick + 205;
  // one that began before the clip: the replay runs ahead of it
  if (end > FROM) add(e.tick, 'plant', k);
  for (let t = Math.max(FROM, e.tick); t < Math.min(TO, end); t++) { const o = 16 + ((t - FROM) * players.length + k) * S + 32; const f = buf.readInt32LE(o); if (f & 1) buf.writeInt32LE(f | 128, o); }
}
write('frames.bin', buf);
for (const p of players) for (const i of p.r.values()) if (i.is_alive) for (const d of i.inventory_as_ids || []) wi(cls(d, p.team));
write('weapons.txt', weapons.join('\n') + '\n');

// ---- loadout: skins are only known for the weapon in hands, so look at the round so far as well
const sk = new Map(), step = [];
for (let t = Math.max(roundStart - 64 * 15, 0); t < TO; t += t < FROM ? 8 : 4) step.push(t);
const drops = new Map(P.parsePlayerSkins(demo).filter((s) => s.item_id).map((s) => [String(s.item_id), s]));
const SP = ['item_def_idx', 'is_alive', 'weapon_skin_id', 'weapon_paint_seed', 'weapon_float', 'weapon_quality', 'item_id_high', 'item_id_low', 'active_weapon_original_owner'];
for (const r of P.parseTicks(demo, SP, step)) {
  const k = pi(r.steamid); if (k < 0 || !r.is_alive) continue;
  const c = cls(r.item_def_idx, players[k].team); if (!c) continue;
  sk.set(k + ' ' + c, r);
}
const lo = [];
players.forEach((p, k) => {
  const has = new Map();
  for (const [i, r] of p.r) if (i >= 0 && i < N && r.is_alive) for (const d of [...(r.inventory_as_ids || []), r.item_def_idx]) { const c = cls(d, p.team); if (c) has.set(c, d); }
  for (const [c, def] of has) {
    const r = sk.get(k + ' ' + c);
    if (!r) { lo.push([k, c, 0, 0, 0, -1, def]); continue; } // never in hands this round: no skin known
    const item = drops.get(String((BigInt(r.item_id_high || 0) << 32n) | BigInt(r.item_id_low || 0)));
    let seed = r.weapon_paint_seed ?? 0, wear = r.weapon_float ?? 0;
    // a weapon without an inventory item is a stock one: the parser then shows the class baseline (somebody else's skin)
    const own = r.item_id_high || r.item_id_low;
    const paint = own ? r.weapon_skin_id || item?.paint_index || 0 : 0;
    if (item && item.paint_index === paint) { seed = item.paint_seed ?? seed; const w = Buffer.alloc(4); w.writeUInt32LE(item.paint_wear >>> 0); if (item.paint_wear) wear = w.readFloatLE(0); }
    if (paint && !(wear > 1e-6 && wear <= 1)) wear = 0.1; // unreadable
    const st = r.weapon_quality === 9 ? 0 : -1; // the parser has no kill count
    lo.push([k, c, paint, paint ? seed : 0, paint ? +wear.toFixed(6) : 0, st, def]);
  }
});
write('loadout.txt', lo.map((x) => x.join('\t')).join('\n') + '\n');

// ---- grenades
const KIND = { CSmokeGrenadeProjectile: 'smoke', CMolotovProjectile: 'fire', CIncendiaryGrenadeProjectile: 'fire', CFlashbangProjectile: 'flash', CHEGrenadeProjectile: 'he', CDecoyProjectile: 'decoy' };
const back = Math.max(roundStart, FROM - RATE * 30);
const by = new Map(), fl = [];
for (const r of P.parseGrenades(demo).filter((r) => KIND[r.grenade_type] && r.x != null && r.tick >= back && r.tick < TO).sort((x, y) => x.tick - y.tick)) {
  let n = by.get(r.grenade_entity_id);
  const l = n && n.p[n.p.length - 1];
  // entity ids are reused: a gap, another kind or another thrower is a new grenade
  if (!n || l[0] < r.tick - RATE || n.k !== KIND[r.grenade_type] || n.by !== String(r.steamid)) { n = { k: KIND[r.grenade_type], by: String(r.steamid), ent: r.grenade_entity_id, p: [] }; by.set(r.grenade_entity_id, n); fl.push(n); }
  n.p.push([r.tick, r.x, r.y, r.z]);
}
const DET = { smokegrenade_detonate: 'smoke', inferno_startburn: 'fire', flashbang_detonate: 'flash', hegrenade_detonate: 'he', decoy_detonate: 'decoy' };
const END = { smoke: 'smokegrenade_expired', fire: 'inferno_expire' };
const booms = Object.entries(DET).flatMap(([n, k]) => evs(n).filter((e) => e.tick >= back && e.tick < TO && e.x != null).map((e) => ({ ...e, k })));
for (const n of fl) {
  // the resting tail is not a movement
  let last = 0;
  for (let i = 1; i < n.p.length; i++) if (Math.abs(n.p[i][1] - n.p[i - 1][1]) + Math.abs(n.p[i][2] - n.p[i - 1][2]) + Math.abs(n.p[i][3] - n.p[i - 1][3]) > 0.5) last = i;
  n.rest = n.p[n.p.length - 1]; n.p.length = last + 1;
}
const ends = Object.fromEntries(Object.entries(END).map(([k, e]) => [k, evs(e)]));
for (const e of booms) {
  // the explosion belongs to the flight of the same kind that ends nearest to it
  let best = null, bd = 200;
  for (const n of fl) if (n.k === e.k && !n.boom && n.p[0][0] <= e.tick && n.rest[0] >= e.tick - RATE) {
    const q = n.p[n.p.length - 1], d = Math.hypot(q[1] - e.x, q[2] - e.y, q[3] - e.z);
    if (d < bd) { bd = d; best = n; }
  }
  if (!best) { best = { k: e.k, by: String(e.user_steamid || ''), p: [] }; fl.push(best); }
  best.boom = e; best.gap = bd;
  if (END[e.k]) best.end = ends[e.k].find((q) => q.entityid === e.entityid && q.tick >= e.tick)?.tick ?? null;
}
fl.sort((x, y) => (x.p[0]?.[0] ?? x.boom.tick) - (y.p[0]?.[0] ?? y.boom.tick));
// ---- the round so far: glass that somebody shot or walked through is broken when the clip starts
{
  const way = [], EVERY = 4, span = [];
  for (let t = roundStart; t < FROM + EVERY; t += EVERY) span.push(Math.min(t, FROM));
  const shots = new Map();
  for (const e of evs('weapon_fire')) if (e.tick >= roundStart && e.tick < FROM && !/knife|bayonet|grenade|molotov|flashbang|decoy|c4|taser/.test(e.weapon)) shots.set(e.tick + ' ' + e.user_steamid, 1);
  const was = new Map(), feet = ['X', 'Y', 'Z', 'is_alive', 'duck_amount'];
  for (const r of P.parseTicks(demo, feet, span)) {
    const q = was.get(r.steamid); was.set(r.steamid, r);
    if (!r.is_alive || r.X == null) continue;
    const d = q && q.is_alive ? Math.hypot(r.X - q.X, r.Y - q.Y, r.Z - q.Z) : 0;
    // too far for a step: put somewhere else
    if (d > 0.5 && d < 100) way.push([r.duck_amount > 0.5 ? 1 : 0, q.X, q.Y, q.Z, r.X, r.Y, r.Z]);
  }
  const rad = Math.PI / 180;
  if (shots.size) for (const r of P.parseTicks(demo, ['X', 'Y', 'Z', 'pitch', 'yaw', DUCK], [...new Set([...shots.keys()].map((k) => +k.split(' ')[0]))])) {
    if (!shots.has(r.tick + ' ' + r.steamid) || r.X == null) continue;
    const z = r.Z + 64 + (r[DUCK] || 0), c = Math.cos(r.pitch * rad) * 8192;
    way.push([2, r.X, r.Y, z, r.X + Math.cos(r.yaw * rad) * c, r.Y + Math.sin(r.yaw * rad) * c, z - Math.sin(r.pitch * rad) * 8192]);
  }
  for (const n of fl) for (let i = 1; i < n.p.length && n.p[i][0] < FROM; i++) if (n.p[i][0] >= roundStart) way.push([3, ...n.p[i - 1].slice(1), ...n.p[i].slice(1)]);
  const b = Buffer.alloc(way.length * 28);
  way.forEach((w, i) => w.forEach((v, j) => (j ? b.writeFloatLE(v, i * 28 + j * 4) : b.writeInt32LE(v, i * 28))));
  write('before.bin', b);
}
let id = 0;
for (const n of fl) {
  const s = n.p[0]?.[0] ?? n.boom.tick;
  const e = n.end ?? (n.boom ? n.boom.tick + (n.k === 'smoke' ? RATE * 25 : n.k === 'fire' ? RATE * 8 : 0) : n.rest[0]);
  if (e < FROM) continue; // gone before the clip
  add(s, 'nade', id, n.k, pi(n.by));
  n.p.forEach((q, i) => { if ((q[0] - s) % 2 === 0 || i === n.p.length - 1) if (!n.boom || q[0] <= n.boom.tick) add(q[0], 'nadepos', id, f1(q[1]), f1(q[2]), f1(q[3])); });
  if (n.boom) add(n.boom.tick, 'nadeboom', id, f1(n.boom.x), f1(n.boom.y), f1(n.boom.z));
  if (n.end != null) add(n.end, 'nadeend', id);
  id++;
}
for (const [n, k] of [['bomb_planted', 'planted'], ['bomb_defused', 'defused'], ['bomb_exploded', 'exploded']])
  for (const e of evs(n).filter((e) => e.tick >= roundStart && e.tick < TO)) {
    const r = P.parseTicks(demo, ['X', 'Y', 'Z'], [e.tick]).find((q) => String(q.steamid) === String(e.user_steamid));
    add(e.tick, 'bomb', k, pi(e.user_steamid), f1(r?.X ?? 0), f1(r?.Y ?? 0), f1(r?.Z ?? 0));
  }
ev.forEach((e, i) => { e.i = i; });
ev.sort((x, y) => x[0] - y[0] || x.i - y.i);
write('events.txt', ev.map((e) => e.join('\t')).join('\n') + '\n');

// ---- the player's HUD
const map = P.parseHeader(demo).map_name;
const own = [...players[0].r.values()].filter((r) => r.tick >= FROM && r.tick < TO);
const at0 = P.parseTicks(demo, ['armor_value', 'has_helmet', 'team_num', 'team_rounds_total', 'crosshair_code'], [FROM]);
const score = (t) => at0.find((r) => r.team_num === t)?.team_rounds_total ?? 0;
const clip = [`map ${map}`, `fr_money ${own[0]?.balance ?? 0}`, `fr_score_t ${score(2)}`, `fr_score_ct ${score(3)}`];
if (roundStart > 0) clip.push(`fr_elapsed ${((FROM - roundStart) / RATE).toFixed(2)}`);
for (const r of at0) if (r.team_num > 1) clip.push(`armor ${r.steamid} ${r.armor_value} ${r.has_helmet ? 1 : 0}`);
const seen = {};
const change = (name, t, v) => { if (v !== seen[name]) { clip.push(`${name} ${t} ${v}`); seen[name] = v; } };
for (const r of own) {
  const t = r.tick - FROM;
  change('hand', t, r[LEFT] ? 0 : 1);
  if (r.balance != null) change('money', t, r.balance);
  change('fov', t, r[FOV] >= 90 ? 0 : r[FOV] || 0);
}
clip.push(`from ${FROM}`);
write('clip.txt', clip.join('\n') + '\n');

// ---- the camera
const live = [...players[0].r.values()].filter((r) => r.is_alive).sort((x, y) => x.tick - y.tick);
// dead before it starts: a kill later in the round is that of a grenade, or of a bot the player took over. The render leaves such a part out
if (!live.some((r) => r.tick >= FROM)) return console.log(JSON.stringify({ map, frames: 0, kills: [], death: FROM, board: null }));
const cam = ['frame,x,y,z,pitch,yaw,roll,fov_h'];
for (let k = 0, i = 0; k < Math.floor((N * 60) / RATE); k++) {
  const t = FROM + (k * RATE) / 60 - LAG;
  while (i + 1 < live.length && live[i + 1].tick <= t) i++;
  const a = live[i], b = live[i + 1] || a, w = b === a ? 0 : Math.min(1, Math.max(0, (t - a.tick) / (b.tick - a.tick)));
  const mix = (f) => f(a) + (f(b) - f(a)) * w;
  const turn = ((((b.yaw - a.yaw) % 360) + 540) % 360) - 180;
  const v = [mix((r) => r.X), mix((r) => r.Y), mix((r) => r.Z + 64 + (r[DUCK] || 0)), mix((r) => r.pitch), a.yaw + turn * w, 0, a[FOV] || 90];
  cam.push([k, ...v.map((x) => x.toFixed(6))].join(','));
}
write('cam.csv', cam.join('\n') + '\n');

// ---- the CS2 recording
const slot = P.parsePlayerInfo(demo).findIndex((p) => String(p.steamid) === pov) + 1;
const timed = own.find((r) => r.game_time != null);
if (!slot || !timed) fail('the player is not in this part of the demo');
const kills = evs('player_death').filter((e) => inR(e) && String(e.attacker_steamid) === pov && String(e.user_steamid) !== pov);
// the match is over: half a second later CS2 leaves the player and shows the winners
const over = own.find((r) => r.tick >= FROM && r[PHASE] === 5);
write('cs2.json', JSON.stringify({
  slot,
  over: over ? over.tick : null,
  offset: Math.round((timed.game_time - timed.tick / RATE) * RATE) / RATE,
  crosshair: at0.find((r) => String(r.steamid) === pov)?.crosshair_code || '',
  kills: kills.map((e) => ({ tick: e.tick, victim: e.user_name, weapon: e.weapon, headshot: !!e.headshot })),
}));
const died = evs('player_death').find((e) => inR(e) && String(e.user_steamid) === pov);
// at the end of a half CS2 puts the scoreboard over the picture
const board = evs('announce_phase_end').find((e) => inR(e) && !kills.some((k) => k.tick >= e.tick));
console.log(JSON.stringify({ map, frames: Math.floor((N * 60) / RATE), kills: kills.map((e) => e.tick), death: died ? died.tick : null, board: board ? board.tick : null }));
