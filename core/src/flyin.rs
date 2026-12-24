// Camera flight at the start of a video (edit pack): the camera catches up with the player from behind, along
// the way they have just walked, and ends inside their head exactly where the first person view goes on. The end
// comes from the positions in the demo, so the cut can't be seen. Every flight is checked against the map.
// The result is an HLAE mirv_campath XML.
use crate::cinecam::{Area, V3, add, len, mul, sub};
use crate::scene3d::Data;

/// How long a flight is and how short it may get, ticks
pub const TICKS: i64 = 192;
pub const LEAST: i64 = 96;
/// The first kill comes this many ticks after the flight at the earliest
pub const CALM: i64 = 64;
/// The path is on for this long before the recording starts: the game's exposure settles
pub const EARLY: i64 = 50;
/// How far back in the demo the player's way is looked at
pub const TRAIL: i64 = 448;
/// The camera at a moment of the game shows the players this many ticks further than the demo has them
const AHEAD: f64 = 3.65;
/// Frames of the path per second
const FPS: f64 = 60.0;
const EYE: f64 = 64.0;
const DUCK: f64 = 18.0;

/// The player over the flight, a row per frame of the path
struct Way {
    eye: Vec<V3>,
    look: Vec<V3>,
    yaw: Vec<f64>,
    pitch: Vec<f64>,
}

fn norm(a: V3) -> V3 {
    mul(a, 1.0 / len(a).max(1e-9))
}

fn mix(a: V3, b: V3, k: f64) -> V3 {
    add(mul(a, 1.0 - k), mul(b, k))
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Gaussian blur over time, the ends are held
fn calm(v: &[V3], sigma: f64) -> Vec<V3> {
    let r = (sigma * 4.0) as i64;
    let k: Vec<f64> = (-r..=r).map(|i| (-0.5 * (i as f64 / sigma).powi(2)).exp()).collect();
    let sum: f64 = k.iter().sum();
    (0..v.len() as i64).map(|i| (-r..=r).zip(&k).fold([0.0; 3], |a, (j, w)| add(a, mul(v[(i + j).clamp(0, v.len() as i64 - 1) as usize], w / sum)))).collect()
}

/// Player's eyes and view between two ticks; None when they are dead or jump somewhere else on the way
fn way(data: &Data, id: &str, from: f64, to: f64) -> Option<Way> {
    let p = data.players.iter().find(|p| p.id == id)?;
    let step = data.step.max(1) as f64;
    let row = |i: i64| -> Option<[f64; 6]> {
        let f = p.f.get(usize::try_from(i).ok()?)?.as_ref()?;
        let g = |n: usize| f.get(n).copied().flatten();
        (g(5)? > 0.5).then_some([g(0)?, g(1)?, g(2)?, g(3)?, g(4)?, g(6).unwrap_or(0.0)])
    };
    let mut out = Way { eye: vec![], look: vec![], yaw: vec![], pitch: vec![] };
    let n = ((to - from) / 64.0 * FPS).round() as i64;
    for i in 0..=n {
        let at = (from + i as f64 * 64.0 / FPS + AHEAD - data.start as f64) / step;
        let (a, b) = (row(at.floor() as i64)?, row(at.floor() as i64 + 1)?);
        let k = at.fract();
        let v: [f64; 6] = std::array::from_fn(|j| if j == 4 { a[4] + ((b[4] - a[4] + 540.0).rem_euclid(360.0) - 180.0) * k } else { a[j] + (b[j] - a[j]) * k });
        let eye = [v[0], v[1], v[2] + EYE - DUCK * v[5]];
        if out.eye.last().is_some_and(|l| len(sub(eye, *l)) > 40.0) {
            return None;
        }
        let (pt, yw) = (v[3].to_radians(), v[4].to_radians());
        out.eye.push(eye);
        out.look.push([pt.cos() * yw.cos(), pt.cos() * yw.sin(), -pt.sin()]);
        out.pitch.push(v[3]);
        out.yaw.push(v[4]);
    }
    Some(out)
}

/// Speed at one end and place at both: the smoothest way there is, the speed rises and falls once
fn glide(p0: V3, v0: V3, p1: V3, v1: V3, secs: f64, t: f64) -> V3 {
    std::array::from_fn(|a| {
        let (d, v) = (p1[a] - p0[a] - v0[a] * secs, v1[a] - v0[a]);
        // zero acceleration at both ends
        let (c3, c4, c5) = ((10.0 * d - 4.0 * v * secs) / secs.powi(3), (7.0 * v * secs - 15.0 * d) / secs.powi(4), (6.0 * d - 3.0 * v * secs) / secs.powi(5));
        p0[a] + v0[a] * t + t.powi(3) * (c3 + t * (c4 + t * c5))
    })
}

/// A flight that ends in the player's head at tick `to`. It may start later than `from` when the player wasn't
/// there yet. Returns the XML and the tick it starts at; None when nothing fits between the walls.
pub fn plan(data: &Data, area: &Area, id: &str, from: i64, to: i64, fov: f64) -> Option<(String, i64)> {
    let mut start = from;
    while to - start >= LEAST {
        // the way before the flight is a bonus: without it the camera starts right behind the player
        for back in [TRAIL - 64, 200, EARLY + 8] {
            if let Some(w) = way(data, id, (start - back) as f64, (to + 24) as f64) {
                if let Some(xml) = path(data, area, &w, start, start - back, to, fov) {
                    return Some((xml, start));
                }
            }
        }
        start += 24;
    }
    None
}

fn path(data: &Data, area: &Area, w: &Way, start: i64, first: i64, to: i64, fov: f64) -> Option<String> {
    let frame = |tick: i64| ((tick - first) as f64 / 64.0 * FPS).round() as usize;
    let (i0, i1) = (frame(start), frame(to));
    let secs = (i1 - i0) as f64 / FPS;
    let trail = calm(&w.eye, 14.0);
    let near = calm(&w.eye, 8.0);
    let look = calm(&w.look, 25.0);
    let v1 = mul(sub(near[(i1 + 3).min(near.len() - 1)], near[i1 - 3]), FPS / 6.0);
    let p1 = w.eye[i1];
    // starting points: back along the player's own way first, then anywhere behind and beside them
    let mut starts: Vec<(V3, V3)> = Vec::new();
    for back in [430.0, 330.0, 240.0] {
        let (mut left, mut i) = (back, i0);
        while i > 0 && left > 0.0 {
            left -= len(sub(trail[i], trail[i - 1]));
            i -= 1;
        }
        if left <= 0.0 {
            let j = (i + 12).min(i0);
            let dir = norm(sub(trail[j], trail[i]));
            starts.extend([44.0, 20.0, 6.0].map(|up| (add(trail[i], [0.0, 0.0, up]), mul(dir, 110.0))));
        }
    }
    let f = norm([look[i0][0], look[i0][1], 0.0]);
    for dist in [360.0, 260.0, 180.0, 120.0] {
        for deg in [0.0f64, 25.0, -25.0, 50.0, -50.0, 80.0, -80.0, 115.0, -115.0, 150.0, -150.0] {
            let (s, c) = deg.to_radians().sin_cos();
            let d = [-(f[0] * c - f[1] * s), -(f[0] * s + f[1] * c), 0.0];
            for up in [50.0, 20.0] {
                let p = add(add(w.eye[i0], mul(d, dist)), [0.0, 0.0, up]);
                starts.push((p, mul(norm(sub(p1, p)), 60.0)));
            }
        }
    }
    for (p0, v0) in starts {
        let lead = EARLY as f64 / 64.0 + 0.2;
        let at = |i: i64| {
            let t = i as f64 / FPS;
            if t < 0.0 { p0 } else if t >= secs { w.eye[(i0 as i64 + i).min(w.eye.len() as i64 - 1) as usize] } else { glide(p0, v0, p1, v1, secs, t) }
        };
        let n = (i1 - i0) as i64;
        let pts: Vec<V3> = (0..=n).map(at).collect();
        let free = |r: f64, a: usize, b: usize| pts[a..=b].iter().step_by(4).all(|p| area.roomy(*p, r));
        let clear = pts.iter().step_by(4).zip(pts.iter().skip(4).step_by(4)).all(|(a, b)| !area.blocked(sub(*a, mul(norm(sub(*b, *a)), 2.0)), add(*b, mul(norm(sub(*b, *a)), 2.0))));
        // close to the player there's as much room as they have
        if !clear || !free(16.0, 0, pts.len() * 3 / 4) || !free(9.0, pts.len() * 3 / 4, pts.len() - 1) || area.blocked(pts[0], w.eye[i0]) {
            continue;
        }
        // the camera looks at a point in front of the player: at the head itself it would whip around at the end
        let aim: Vec<V3> = (0..w.eye.len())
            .map(|k| {
                let i = k as i64 - i0 as i64;
                let q = (i as f64 / n as f64).clamp(0.0, 1.0);
                let q = q * q * q * (q * (6.0 * q - 15.0) + 10.0);
                let e = smooth((i as f64 - (n as f64 - 45.0)) / 45.0);
                let g = add(mix(trail[k], w.eye[k], e), mul(mix(look[k], w.look[k], e), 230.0));
                add(g, [0.0, 0.0, -30.0 * (1.0 - q)])
            })
            .collect();
        let soft = calm(&aim, 9.0);
        let (mut rows, mut last, mut fast) = (Vec::new(), None::<f64>, 0f64);
        for i in -((lead * FPS) as i64)..=n + 20 {
            let k = (i0 as i64 + i).clamp(0, w.eye.len() as i64 - 1) as usize;
            let q = (i as f64 / n as f64).clamp(0.0, 1.0);
            let q = q * q * q * (q * (6.0 * q - 15.0) + 10.0);
            let e = smooth((i as f64 - (n as f64 - 45.0)) / 45.0);
            let c = at(i);
            let d = sub(mix(soft[k], aim[k], e), c);
            let (mut yaw, mut pitch) = (d[1].atan2(d[0]).to_degrees(), (-d[2]).atan2(d[0].hypot(d[1])).to_degrees());
            if i >= n {
                (yaw, pitch) = (w.yaw[k], w.pitch[k]);
            }
            if let Some(l) = last {
                yaw = l + (yaw - l + 540.0).rem_euclid(360.0) - 180.0;
                if i < n - 30 {
                    fast = fast.max((yaw - l).abs() * FPS);
                }
            }
            last = Some(yaw);
            let wide = (0.75 + 0.25 * q) / (fov.to_radians() / 2.0).tan();
            rows.push((i, c, pitch, yaw, (1.0 / wide).atan().to_degrees() * 2.0));
        }
        if fast > 110.0 {
            continue;
        }
        let mut body = String::new();
        for (i, c, pitch, yaw, fov) in rows.iter().step_by(2) {
            let time = data.offset + start as f64 / 64.0 + *i as f64 / FPS;
            body += &format!("<p t=\"{time:.5}\" x=\"{:.3}\" y=\"{:.3}\" z=\"{:.3}\" fov=\"{fov:.3}\" rx=\"0\" ry=\"{pitch:.3}\" rz=\"{yaw:.3}\"/>\n", c[0], c[1], c[2]);
        }
        return Some(format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<campath>\n<points>\n{body}</points>\n</campath>\n"));
    }
    None
}

/// Everything the flight can come near to
pub fn bounds(data: &Data, id: &str) -> Option<(V3, V3)> {
    let p = data.players.iter().find(|p| p.id == id)?;
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for f in p.f.iter().flatten() {
        for a in 0..3 {
            if let Some(v) = f.get(a).copied().flatten() {
                lo[a] = lo[a].min(v);
                hi[a] = hi[a].max(v);
            }
        }
    }
    (lo[0] <= hi[0]).then(|| (sub(lo, [460.0, 460.0, 80.0]), add(hi, [460.0, 460.0, 200.0])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::Player;

    /// Walks along x at 200 units a second and looks a bit to the left
    fn walking() -> Data {
        let f = (0..400).map(|i| Some([i as f64 * 6.25, 0.0, 0.0, 5.0, 10.0, 1.0, 0.0, 100.0].map(Some).to_vec())).collect();
        Data { step: 2, start: 0, offset: 1.0, players: vec![Player { id: "a".into(), name: String::new(), team: 2, f, w: vec![], z: vec![] }], ..Data::default() }
    }

    fn rows(xml: &str) -> Vec<[f64; 7]> {
        xml.lines().filter(|l| l.starts_with("<p ")).map(|l| { let v: Vec<f64> = l.split('"').skip(1).step_by(2).map(|v| v.parse().unwrap()).collect(); [v[0], v[1], v[2], v[3], v[4], v[6], v[7]] }).collect()
    }

    #[test]
    fn ends_in_the_head_and_never_jerks() {
        let d = walking();
        let area = Area::empty();
        let (xml, start) = plan(&d, &area, "a", 460, 652, 90.0).unwrap();
        assert_eq!(start, 460);
        let r = rows(&xml);
        let end = r.iter().min_by(|a, b| (a[0] - 1.0 - 652.0 / 64.0).abs().total_cmp(&(b[0] - 1.0 - 652.0 / 64.0).abs())).unwrap();
        let x = (end[0] - 1.0) * 200.0 + AHEAD * 3.125;
        assert!((end[1] - x).abs() < 1.0 && end[2].abs() < 1.0 && (end[3] - 64.0).abs() < 0.1, "{end:?} {x}");
        assert!((end[4] - 90.0).abs() < 0.2 && (end[5] - 5.0).abs() < 0.5 && (end[6] - 10.0).abs() < 0.5, "{end:?}");
        // it starts behind, and neither the speed nor the view jumps
        assert!(r[0][1] < 460.0 * 3.125 - 200.0);
        let v: Vec<f64> = r.windows(2).map(|w| ((w[1][1] - w[0][1]).powi(2) + (w[1][2] - w[0][2]).powi(2)).sqrt() * 30.0).collect();
        let from = r.iter().position(|p| p[0] - 1.0 >= 460.0 / 64.0 + 0.1).unwrap();
        assert!(v[from..].windows(2).all(|w| (w[1] - w[0]).abs() < 40.0), "{v:?}");
        assert!(r[from..].windows(2).all(|w| (w[1][6] - w[0][6]).abs() < 4.0));
    }

    #[test]
    fn no_flight_through_a_teleport() {
        let mut d = walking();
        for f in d.players[0].f.iter_mut().take(300).flatten() {
            f[1] = Some(3000.0);
        }
        // the player is there from tick 600 on: too short for a flight that ends at 652, enough for 780
        assert!(plan(&d, &Area::empty(), "a", 460, 652, 90.0).is_none());
        assert!(plan(&d, &Area::empty(), "a", 588, 768, 90.0).is_some_and(|p| p.1 > 640));
    }
}
