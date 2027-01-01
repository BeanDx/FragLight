//! What the light of a map is made of: its walls, its sun and its lamps.
use glam::{Mat4, Vec3, Vec4};
use std::collections::HashMap;
use std::path::Path;

/// A lamp of the map that the game shows as a thing, not only as light on the walls
#[derive(serde::Deserialize, Clone)]
pub struct Lamp {
    pub pos: [f32; 3],
    pub dir: [f32; 3],
    pub color: [f32; 3],
    pub power: f32,
    pub range: f32,
    pub inner: f32,
    pub outer: f32,
    pub size: f32,
}

/// Lamps of the maps we know, empty for the others
pub fn lamps(map: &str) -> Vec<Lamp> {
    serde_json::from_str::<HashMap<String, Vec<Lamp>>>(include_str!("lamps.json")).ok().and_then(|mut m| m.remove(map)).unwrap_or_default()
}

/// Walls of the map in game units, only what light doesn't go through
pub struct Map {
    /// 20 bytes each: position f32 x3, normal i8 x4, color u8 x4
    pub verts: Vec<u8>,
    pub idx: Vec<u32>,
    pub(crate) lo: Vec3,
    pub(crate) hi: Vec3,
}

impl Map {
    /// The map prepared by scripts/slim-map.cjs: the solid triangles go first, their number is in the header
    pub fn open(file: &Path) -> Result<Map, String> {
        let b = std::fs::read(file).map_err(|e| e.to_string())?;
        let num = |o: usize| b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize);
        let (v, i, solid) = (num(4), num(8), num(12));
        if !b.starts_with(b"S3D2") || solid == 0 || solid > i || b.len() < 16 + v * 20 + i * 4 {
            return Err("the map file is damaged or too old".into());
        }
        let mut verts = Vec::with_capacity(v * 20);
        for k in 0..v {
            verts.extend_from_slice(&b[16 + k * 12..][..12]);
            verts.extend_from_slice(&b[16 + v * 12 + k * 4..][..4]);
            verts.extend_from_slice(&b[16 + v * 16 + k * 4..][..4]);
        }
        let idx: Vec<u32> = b[16 + v * 20..][..solid * 4].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        if idx.iter().any(|&k| k as usize >= v) {
            return Err("the map file is damaged".into());
        }
        let mut m = Map { verts, idx, lo: Vec3::MAX, hi: Vec3::MIN };
        let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
        for &k in &m.idx {
            let p = m.at(k);
            (lo, hi) = (lo.min(p), hi.max(p));
        }
        (m.lo, m.hi) = (lo, hi);
        Ok(m)
    }

    pub(crate) fn at(&self, k: u32) -> Vec3 {
        let b = &self.verts[k as usize * 20..][..12];
        Vec3::from_array([0, 4, 8].map(|o| f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])))
    }
}

/// The sun as the map has it: pitch and yaw of its rays and its color
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Sun {
    pub pitch: f32,
    pub yaw: f32,
    pub color: [f32; 3],
    /// not on maps with a dull sky
    pub shines: bool,
}

impl Default for Sun {
    fn default() -> Sun {
        Sun { pitch: 50.0, yaw: 45.0, color: [255.0, 226.0, 194.0], shines: true }
    }
}

impl Sun {
    /// Towards the sun
    pub(crate) fn to(&self) -> Vec3 {
        // at the horizon the shadows would have no end
        let (p, y) = (self.pitch.clamp(15.0, 88.0).to_radians(), self.yaw.to_radians());
        -Vec3::new(p.cos() * y.cos(), p.cos() * y.sin(), -p.sin())
    }

    /// Color of its light; the eye gets used to most of it
    pub(crate) fn light(&self) -> Vec3 {
        if !self.shines {
            return Vec3::ZERO;
        }
        let c = Vec3::from_array(self.color.map(|c| (c.clamp(1.0, 255.0) / 255.0).powf(2.2)));
        Vec3::ONE.lerp(c / bright(c), 0.10)
    }

    /// The whole map as the sun sees it, units in a point of its shadow and how deep the picture is
    pub(crate) fn view(&self, m: &Map, size: u32) -> (Mat4, f32, f32) {
        let view = Mat4::look_to_rh(Vec3::ZERO, -self.to(), Vec3::Z);
        let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
        for &k in &m.idx {
            let p = view.transform_point3(m.at(k));
            (lo, hi) = (lo.min(p), hi.max(p));
        }
        let (c, s) = ((lo + hi) / 2.0, (hi.x - lo.x).max(hi.y - lo.y) / 2.0 + 20.0);
        (Mat4::orthographic_rh(c.x - s, c.x + s, c.y - s, c.y + s, -hi.z - 50.0, -lo.z + 50.0) * view, 2.0 * s / size as f32, hi.z - lo.z + 100.0)
    }
}

pub(crate) fn bright(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

/// The map as the rain sees it, straight from above
pub(crate) fn rain(m: &Map) -> Mat4 {
    let (c, r) = ((m.lo + m.hi) / 2.0, (m.hi.x - m.lo.x).max(m.hi.y - m.lo.y) / 2.0 + 8.0);
    let (lo, hi) = (m.lo.z - 8.0, m.hi.z + 8.0);
    Mat4::from_cols(Vec4::new(1.0 / r, 0.0, 0.0, -c.x / r), Vec4::new(0.0, 1.0 / r, 0.0, -c.y / r), Vec4::new(0.0, 0.0, -1.0 / (hi - lo), hi / (hi - lo)), Vec4::W).transpose()
}

/// Finds the floor under a point, for the mirror in the puddles
pub(crate) struct Floor {
    at: HashMap<(i32, i32), Vec<[Vec3; 3]>>,
}

impl Floor {
    const CELL: f32 = 96.0;

    pub fn new(m: &Map) -> Floor {
        let mut at: HashMap<(i32, i32), Vec<[Vec3; 3]>> = HashMap::new();
        for t in m.idx.chunks_exact(3) {
            let p = [t[0], t[1], t[2]].map(|k| m.at(k));
            if (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero().z.abs() < 0.7 {
                continue;
            }
            let (a, b) = (p[0].min(p[1]).min(p[2]) / Self::CELL, p[0].max(p[1]).max(p[2]) / Self::CELL);
            // something as big as the map isn't a floor to walk on
            if b.x - a.x > 60.0 || b.y - a.y > 60.0 {
                continue;
            }
            for x in a.x.floor() as i32..=b.x.floor() as i32 {
                for y in a.y.floor() as i32..=b.y.floor() as i32 {
                    at.entry((x, y)).or_default().push(p);
                }
            }
        }
        Floor { at }
    }

    pub fn under(&self, p: Vec3) -> f32 {
        let mut z = f32::MIN;
        for [a, b, c] in self.at.get(&((p.x / Self::CELL).floor() as i32, (p.y / Self::CELL).floor() as i32)).into_iter().flatten() {
            let d = (b.y - c.y) * (a.x - c.x) + (c.x - b.x) * (a.y - c.y);
            if d.abs() < 1e-6 {
                continue;
            }
            let u = ((b.y - c.y) * (p.x - c.x) + (c.x - b.x) * (p.y - c.y)) / d;
            let v = ((c.y - a.y) * (p.x - c.x) + (a.x - c.x) * (p.y - c.y)) / d;
            if u < 0.0 || v < 0.0 || u + v > 1.0 {
                continue;
            }
            let h = a.z * u + b.z * v + c.z * (1.0 - u - v);
            if h < p.z - 20.0 && h > z {
                z = h;
            }
        }
        if z < p.z - 400.0 { p.z - 64.0 } else { z }
    }
}
