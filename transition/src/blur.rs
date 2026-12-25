// Motion blur: a frame is the average of many moments around it. The shape of the exposure is the one the games are
// recorded with: flat, softened by a cosine at both ends.
use crate::io::FPS;

/// share of the exposure each soft end takes
const EDGE: f32 = 0.2;
/// exposure of moving pieces and outlines without motion blur, in frames
const SHARP: f32 = 0.5;

pub struct Exposure {
    /// frames; 0 = off, only the pieces keep a short exposure
    pub frames: f32,
    fps: f32,
}

impl Exposure {
    pub fn new(frames: f32, fps: f32) -> Exposure {
        Exposure { frames: frames.clamp(0.0, 6.0 * fps / FPS), fps }
    }

    /// without motion blur, for the same video
    pub fn off(&self) -> Exposure {
        Exposure { frames: 0.0, fps: self.fps }
    }

    pub fn on(&self) -> bool {
        self.frames > 0.0
    }

    /// exposure of the pieces in frames
    pub fn pieces(&self) -> f32 {
        self.frames.max(SHARP)
    }

    /// `n` equally important moments of an exposure, -0.5 to 0.5
    pub fn shares(&self, n: usize) -> Vec<f32> {
        let even = (0..n).map(|i| (i as f32 + 0.5) / n as f32);
        if !self.on() {
            return even.map(|u| u - 0.5).collect();
        }
        even.map(share).collect()
    }

    /// the same for the pieces, in seconds
    pub fn moments(&self, n: usize) -> Vec<f32> {
        self.shares(n).into_iter().map(|u| u * self.pieces() / self.fps).collect()
    }

    /// first and last moment that counts for the pieces, in seconds
    pub fn ends(&self) -> Vec<f32> {
        if self.on() { vec![-0.5 * self.pieces() / self.fps, 0.5 * self.pieces() / self.fps] } else { vec![] }
    }

    /// how many moments a movement of so many steps needs; always `least` without motion blur
    pub fn count(&self, steps: f32, least: usize, most: usize) -> usize {
        if self.on() { (steps.ceil() as usize).clamp(least, most) } else { least }
    }
}

/// weight of the exposure from its beginning up to `x` (0..1)
fn sum(x: f32) -> f32 {
    use std::f32::consts::PI;
    let end = |x: f32| 0.5 * (x - EDGE / PI * (PI * x / EDGE).sin());
    if x < EDGE {
        end(x)
    } else if x <= 1.0 - EDGE {
        0.5 * EDGE + x - EDGE
    } else {
        1.0 - EDGE - end(1.0 - x)
    }
}

/// the moment up to which the share `u` of the light has come in
fn share(u: f32) -> f32 {
    let (mut a, mut b) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let m = 0.5 * (a + b);
        if sum(m) < u * (1.0 - EDGE) { a = m } else { b = m }
    }
    a - 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposure() {
        let v = Exposure::new(2.5, FPS).shares(1000);
        assert!(v.windows(2).all(|p| p[0] < p[1]));
        assert!((v[0] + v[999]).abs() < 1e-3 && v[0] > -0.5);
        // the flat part has an even density, the ends are thinner
        let count = |a: f32, b: f32| v.iter().filter(|x| **x >= a && **x < b).count() as f32;
        assert!((count(-0.2, 0.0) - 250.0).abs() < 4.0);
        assert!((count(-0.5, -0.3) - 125.0).abs() < 4.0);
    }
}
