// Third-person kill inserts (edit pack): the moment of a kill is recorded a second time from a free
// camera next to the players and spliced into the clip in slow motion. This picks the shot: a few camera
// templates around the shooter and the victim, each checked against the map geometry so the camera
// is not inside a wall and sees the subject. The result is an HLAE mirv_campath XML.
use crate::scene3d::{Data, MapMesh};

/// insert window around the kill, in ticks: a bit of the approach, the shot and the fall
pub const BEFORE: i64 = 22;
pub const AFTER: i64 = 51;
const FOV: f64 = 68.0;
/// eye height standing and crouched, chest of a standing player
const EYE: f64 = 64.0;
const EYE_DUCK: f64 = 46.0;
const CHEST: f64 = 46.0;

pub(crate) type V3 = [f64; 3];

pub(crate) fn sub(a: V3, b: V3) -> V3 { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }
pub(crate) fn add(a: V3, b: V3) -> V3 { [a[0] + b[0], a[1] + b[1], a[2] + b[2]] }
pub(crate) fn mul(a: V3, k: f64) -> V3 { [a[0] * k, a[1] * k, a[2] * k] }
pub(crate) fn dot(a: V3, b: V3) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
pub(crate) fn cross(a: V3, b: V3) -> V3 { [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]] }
pub(crate) fn len(a: V3) -> f64 { dot(a, a).sqrt() }

/// Map triangles near the action only: ray tests then stay cheap
pub struct Area {
    tris: Vec<[V3; 3]>,
}

impl Area {
    #[cfg(test)]
    pub(crate) fn empty() -> Area {
        Area { tris: vec![] }
    }

    pub fn new(mesh: &MapMesh, lo: V3, hi: V3) -> Area {
        let pos = |i: u32| -> V3 {
            let o = i as usize * 20;
            let f = |k: usize| f32::from_le_bytes([mesh.verts[o + k], mesh.verts[o + k + 1], mesh.verts[o + k + 2], mesh.verts[o + k + 3]]) as f64;
            [f(0), f(4), f(8)]
        };
        let mut tris = Vec::new();
        for t in mesh.idx.chunks_exact(3) {
            let p = [pos(t[0]), pos(t[1]), pos(t[2])];
            let out = (0..3).any(|a| p.iter().all(|v| v[a] < lo[a]) || p.iter().all(|v| v[a] > hi[a]));
            if !out {
                tris.push(p);
            }
        }
        Area { tris }
    }

    /// Something of the map between a and b (Möller–Trumbore, both sides of the triangle)
    pub fn blocked(&self, a: V3, b: V3) -> bool {
        let d = sub(b, a);
        let l = len(d);
        if l < 1e-6 {
            return false;
        }
        let d = mul(d, 1.0 / l);
        self.tris.iter().any(|t| {
            let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
            let p = cross(d, e2);
            let det = dot(e1, p);
            if det.abs() < 1e-9 {
                return false;
            }
            let inv = 1.0 / det;
            let s = sub(a, t[0]);
            let u = dot(s, p) * inv;
            if !(0.0..=1.0).contains(&u) {
                return false;
            }
            let q = cross(s, e1);
            let v = dot(d, q) * inv;
            if v < 0.0 || u + v > 1.0 {
                return false;
            }
            let hit = dot(e2, q) * inv;
            hit > 0.5 && hit < l - 0.5
        })
    }

    /// The camera has room around it: no wall closer than r in any of the six directions
    pub(crate) fn roomy(&self, c: V3, r: f64) -> bool {
        [[r, 0.0, 0.0], [-r, 0.0, 0.0], [0.0, r, 0.0], [0.0, -r, 0.0], [0.0, 0.0, r], [0.0, 0.0, -r]]
            .iter()
            .all(|o| !self.blocked(c, add(c, *o)))
    }
}

/// A player's state at a tick from scene.cjs: position, yaw, alive, duck
fn state(data: &Data, id: &str, tick: i64) -> Option<(V3, f64, bool, f64)> {
    let p = data.players.iter().find(|p| p.id == id)?;
    let step = data.step.max(1);
    let i = ((tick - data.start) as f64 / step as f64).round().max(0.0) as usize;
    // the nearest frame with data, looking back (a dead player's last frames may be empty)
    (0..=i.min(p.f.len().saturating_sub(1))).rev().find_map(|k| {
        let f = p.f.get(k)?.as_ref()?;
        let g = |n: usize| f.get(n).copied().flatten();
        Some(([g(0)?, g(1)?, g(2)?], g(4).unwrap_or(0.0), g(5).unwrap_or(1.0) > 0.5, g(6).unwrap_or(0.0)))
    })
}

/// No player body right next to the camera or across its view of the target (a head filling half the
/// frame). owner is whose body the target point is on, it may be in the line of sight.
fn clear_of_players(data: &Data, cam: V3, tg: V3, t: i64, owner: &str) -> bool {
    let d = sub(tg, cam);
    let l2 = dot(d, d).max(1e-6);
    data.players.iter().all(|p| {
        let Some((pos, _, alive, _)) = state(data, &p.id, t) else { return true };
        if !alive && p.id != owner {
            return true;
        }
        // body as a few points from the feet to the head
        [12.0, 36.0, 60.0].iter().all(|&h| {
            let c = add(pos, [0.0, 0.0, h]);
            if len(sub(c, cam)) < 44.0 {
                return false;
            }
            if p.id == owner {
                return true;
            }
            let u = (dot(sub(c, cam), d) / l2).clamp(0.0, 1.0);
            len(sub(c, add(cam, mul(d, u)))) > 22.0
        })
    })
}

/// What the camera looks at
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Subject {
    /// the victim from the shooter's side: the hit and the fall
    Victim,
    /// the shooter from the front: muzzle flash in the face
    Shooter,
    /// over the shooter's shoulder toward the victim
    Shoulder,
}

/// Camera path for one kill. prefer rotates the subject order, so neighbouring clips get different shots.
/// Returns the XML and which shot was taken, or None if no template fits the geometry.
pub fn plan(data: &Data, area: &Area, kill: i64, shooter: &str, victim: &str, prefer: usize) -> Option<(String, Subject)> {
    let (a_pos, ..) = state(data, shooter, kill)?;
    let (v_pos, _, _, _) = state(data, victim, kill - 2)?;
    let eye = |p: V3, duck: f64| add(p, [0.0, 0.0, EYE - (EYE - EYE_DUCK) * duck]);
    let v_chest = add(v_pos, [0.0, 0.0, CHEST]);
    let flat = |v: V3| { let l = (v[0] * v[0] + v[1] * v[1]).sqrt().max(1e-6); [v[0] / l, v[1] / l, 0.0] };
    let dir = flat(sub(v_pos, a_pos));
    let rot = |v: V3, deg: f64| { let (s, c) = deg.to_radians().sin_cos(); [v[0] * c - v[1] * s, v[0] * s + v[1] * c, 0.0] };

    let mut order = [Subject::Victim, Subject::Shooter, Subject::Shoulder];
    order.rotate_left(prefer % 3);
    // where the subject stands over the insert: start, kill and end (a camera that is fine only at the kill
    // tick would still clip through a wall when the subject moves)
    let ticks = [kill - BEFORE, kill - BEFORE / 2, kill, kill + AFTER / 2, kill + AFTER];
    for subj in order {
        let (angles, dists, heights): (&[f64], &[f64], &[f64]) = match subj {
            Subject::Victim => (&[35.0, -35.0, 55.0, -55.0, 20.0, -20.0], &[110.0, 140.0, 85.0], &[8.0, 24.0, -6.0]),
            Subject::Shooter => (&[40.0, -40.0, 60.0, -60.0, 25.0, -25.0], &[80.0, 105.0, 65.0], &[2.0, 14.0, -8.0]),
            Subject::Shoulder => (&[18.0, -18.0, 28.0, -28.0], &[55.0, 75.0], &[10.0, 18.0]),
        };
        // target point (what the camera aims at) at a tick
        let target = |t: i64| -> Option<V3> {
            Some(match subj {
                Subject::Victim => add(state(data, victim, t)?.0, [0.0, 0.0, CHEST + 6.0]),
                Subject::Shooter => { let (p, _, _, d) = state(data, shooter, t)?; add(eye(p, d), [0.0, 0.0, -4.0]) }
                Subject::Shoulder => add(state(data, victim, t.min(kill))?.0, [0.0, 0.0, CHEST]),
            })
        };
        for &dist in dists {
            for &h in heights {
                for &ang in angles {
                    // camera offset from its anchor, fixed for the whole insert; the camera follows the anchor
                    let off = match subj {
                        Subject::Victim => add(mul(rot(dir, ang), -dist), [0.0, 0.0, h]),
                        Subject::Shooter => add(mul(rot(dir, ang), dist), [0.0, 0.0, h]),
                        Subject::Shoulder => add(mul(rot(dir, ang), -dist), [0.0, 0.0, h]),
                    };
                    let anchor = |t: i64| -> Option<V3> {
                        Some(match subj {
                            Subject::Victim => add(state(data, victim, t.min(kill))?.0, [0.0, 0.0, CHEST]),
                            Subject::Shooter | Subject::Shoulder => { let (p, _, _, d) = state(data, shooter, t)?; eye(p, d) }
                        })
                    };
                    let ok = ticks.iter().all(|&t| {
                        let (Some(an), Some(tg)) = (anchor(t), target(t)) else { return false };
                        let cam = add(an, off);
                        let owner = if subj == Subject::Shooter { shooter } else { victim };
                        area.roomy(cam, 14.0) && !area.blocked(cam, tg) && clear_of_players(data, cam, tg, t, owner)
                            // the victim is seen from the shoulder too
                            && (subj != Subject::Shoulder || !area.blocked(cam, v_chest))
                    });
                    if ok {
                        return Some((path_xml(data, &anchor, &target, off, kill), subj));
                    }
                }
            }
        }
    }
    None
}

/// The camera follows its anchor with a fixed offset that slowly shrinks (a push-in) and aims at the target
fn path_xml(data: &Data, anchor: &dyn Fn(i64) -> Option<V3>, target: &dyn Fn(i64) -> Option<V3>, off: V3, kill: i64) -> String {
    let (from, to) = (kill - BEFORE - 8, kill + AFTER + 8);
    let mut body = String::new();
    let mut t = from;
    let (mut last_c, mut last_t) = (None::<V3>, None::<V3>);
    while t <= to {
        let x = ((t - from) as f64 / (to - from) as f64).clamp(0.0, 1.0);
        // push-in: 1.12 of the offset at the start, 0.88 at the end
        let k = 1.12 - 0.24 * (x * x * (3.0 - 2.0 * x));
        let (an, tg) = match (anchor(t), target(t)) {
            (Some(a), Some(g)) => (a, g),
            _ => match (last_c, last_t) { (Some(a), Some(g)) => (a, g), _ => { t += 4; continue } },
        };
        // smooth the anchor a little: players jitter between frames
        let an = match last_c { Some(p) => add(mul(p, 0.35), mul(an, 0.65)), None => an };
        let tg = match last_t { Some(p) => add(mul(p, 0.35), mul(tg, 0.65)), None => tg };
        last_c = Some(an);
        last_t = Some(tg);
        let cam = add(an, mul(off, k));
        let d = sub(tg, cam);
        let yaw = d[1].atan2(d[0]).to_degrees();
        let pitch = (-d[2]).atan2((d[0] * d[0] + d[1] * d[1]).sqrt()).to_degrees();
        let time = data.offset + t as f64 / 64.0;
        body += &format!(
            "<p t=\"{time:.5}\" x=\"{:.2}\" y=\"{:.2}\" z=\"{:.2}\" fov=\"{FOV}\" rx=\"0\" ry=\"{pitch:.3}\" rz=\"{yaw:.3}\"/>\n",
            cam[0], cam[1], cam[2]
        );
        t += 4;
    }
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<campath>\n<points>\n{body}</points>\n</campath>\n")
}

/// Bounding box of the action with room for the camera
pub fn bounds(data: &Data, ids: &[&str], kill: i64) -> Option<(V3, V3)> {
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for id in ids {
        for t in [kill - BEFORE, kill, kill + AFTER] {
            let (p, ..) = state(data, id, t)?;
            for a in 0..3 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
    }
    Some((sub(lo, [260.0, 260.0, 120.0]), add(hi, [260.0, 260.0, 220.0])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::Player;

    fn wall_mesh() -> MapMesh {
        // a wall at x = 100 from y -500..500, z -100..400, and a floor at z = 0
        let quads = [
            [[100.0, -500.0, -100.0], [100.0, 500.0, -100.0], [100.0, 500.0, 400.0], [100.0, -500.0, 400.0]],
            [[-1000.0, -1000.0, 0.0], [1000.0, -1000.0, 0.0], [1000.0, 1000.0, 0.0], [-1000.0, 1000.0, 0.0]],
        ];
        let (mut verts, mut idx) = (Vec::new(), Vec::new());
        for q in quads {
            let base = (verts.len() / 20) as u32;
            for p in q {
                for c in p {
                    verts.extend_from_slice(&(c as f32).to_le_bytes());
                }
                verts.extend_from_slice(&[0u8; 8]);
            }
            idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        MapMesh { verts, idx, min: [-1000.0; 3], max: [1000.0; 3] }
    }

    fn player(id: &str, x: f64, y: f64) -> Player {
        let f = (0..200).map(|_| Some(vec![Some(x), Some(y), Some(0.0), Some(0.0), Some(0.0), Some(1.0), Some(0.0), Some(100.0)])).collect();
        Player { id: id.into(), name: String::new(), team: 2, f, w: vec![], z: vec![] }
    }

    #[test]
    fn camera_avoids_the_wall() {
        let mesh = wall_mesh();
        // shooter at x=-300, victim at x=0, the wall 100 units behind the victim
        let data = Data { step: 2, start: 0, offset: 1.0, players: vec![player("a", -300.0, 0.0), player("v", 0.0, 0.0)], ..Data::default() };
        let (lo, hi) = bounds(&data, &["a", "v"], 100).unwrap();
        let area = Area::new(&mesh, lo, hi);
        assert!(area.blocked([0.0, 0.0, 50.0], [200.0, 0.0, 50.0]));
        assert!(!area.blocked([0.0, 0.0, 50.0], [-200.0, 0.0, 50.0]));
        for prefer in 0..3 {
            let (xml, _) = plan(&data, &area, 100, "a", "v", prefer).expect("a shot");
            // every camera point is on the near side of the wall and above the floor
            for line in xml.lines().filter(|l| l.starts_with("<p ")) {
                let num = |k: &str| -> f64 {
                    let s = &line[line.find(&format!(" {k}=\"")).unwrap() + k.len() + 3..];
                    s[..s.find('"').unwrap()].parse().unwrap()
                };
                assert!(num("x") < 86.0 && num("z") > 14.0, "{line}");
            }
        }
    }
}
