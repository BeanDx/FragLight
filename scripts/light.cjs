// Свет, который есть только в демке, для нового света (core/src/rec/light.rs): огонь, взрывы, дымы и выстрелы.
// argv: <demo>
// stdout: JSON [{ k: smoke|fire|he|flash|shot, t: тик начала, e: тик конца, p: [x, y, z] }, ...]
const { parseEvent, parseEvents } = require("@laihoe/demoparser2");

// сколько секунд горит молотов и стоит дым, если демка не сказала, когда они кончились
const FIRE = 7.2, SMOKE = 20;
// от глаз до дула
const MUZZLE = 44;
const SILENT = /knife|bayonet|grenade|flashbang|molotov|decoy|smoke|c4|healthshot|taser|silencer/;

try {
  const file = process.argv[2];
  const ev = parseEvents(file, ["inferno_startburn", "inferno_expire", "inferno_extinguish", "flashbang_detonate", "hegrenade_detonate", "smokegrenade_detonate", "smokegrenade_expired"]);
  const out = [];
  const add = (k, t, e, x, y, z) => out.push({ k, t, e, p: [x, y, z].map((v) => +v.toFixed(1)) });
  // чем кончилось: то же событие той же гранаты, самое раннее после начала
  const ends = new Map();
  for (const r of ev) {
    if (!/expire|extinguish/.test(r.event_name)) continue;
    if (!ends.has(r.entityid)) ends.set(r.entityid, []);
    ends.get(r.entityid).push(r);
  }
  const end = (r, names, secs) => {
    const own = (ends.get(r.entityid) || []).filter((q) => names.test(q.event_name) && q.tick >= r.tick).map((q) => q.tick);
    return Math.round(Math.min(r.tick + 64 * secs, ...own));
  };
  for (const r of ev) {
    if (r.x == null) continue;
    const { tick: t, x, y, z } = r;
    if (r.event_name === "inferno_startburn") add("fire", t, end(r, /inferno/, FIRE), x, y, z);
    else if (r.event_name === "smokegrenade_detonate") add("smoke", t, end(r, /smokegrenade/, SMOKE), x, y, z);
    else if (r.event_name === "hegrenade_detonate") add("he", t, t + 22, x, y, z);
    else if (r.event_name === "flashbang_detonate") add("flash", t, t + 10, x, y, z);
  }
  const Q = Math.PI / 180;
  for (const r of parseEvent(file, "weapon_fire", ["X", "Y", "Z", "pitch", "yaw", "duck_amount"], [])) {
    if (r.user_X == null || SILENT.test(r.weapon || "")) continue;
    const p = r.user_pitch * Q, y = r.user_yaw * Q, high = 64 - 18 * (r.user_duck_amount || 0);
    add("shot", r.tick, r.tick + 3, r.user_X + Math.cos(p) * Math.cos(y) * MUZZLE, r.user_Y + Math.cos(p) * Math.sin(y) * MUZZLE, r.user_Z + high - Math.sin(p) * MUZZLE - 5);
  }
  process.stdout.write(JSON.stringify(out));
} catch (e) {
  process.stderr.write(String(e && e.message ? e.message : e));
  process.exit(1);
}
