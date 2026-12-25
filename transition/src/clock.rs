// Which recorded frame a frame of the video shows. Between the transitions both run side by side; in a transition the
// time of the game may go slower or faster, or run down, stand still and start again.
use crate::io::FPS;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Part {
    /// frame of the video and recorded frame at the beginning
    video: f64,
    rec: f64,
    /// recorded frames per frame of the video
    rate: f64,
    stop: Option<Stop>,
}

/// The time runs down, stands still and runs up again: at both ends it is as fast as the rest of the video
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stop {
    /// frames of the video: all, running down, running up
    len: f64,
    down: f64,
    up: f64,
}

/// share of the way down that is used for running down, the rest is for running up
const DOWN: f64 = 0.25;

/// from 0 to 1 without a jerk, and how much has come together until then
fn soft(y: f64) -> f64 {
    y * y * (3.0 - 2.0 * y)
}
fn soft_sum(y: f64) -> f64 {
    y * y * y * (1.0 - 0.5 * y)
}

impl Stop {
    fn new(s: &Span) -> Stop {
        let ramps = 2.0 * s.rec as f64;
        Stop { len: s.len as f64, down: ramps * DOWN, up: ramps * (1.0 - DOWN) }
    }

    fn speed(&self, x: f64) -> f64 {
        if x < self.down { 1.0 - soft(x / self.down) } else { soft(((x - self.len + self.up) / self.up).clamp(0.0, 1.0)) }
    }

    /// recorded frames that have gone by
    fn gone(&self, x: f64) -> f64 {
        if x < self.down {
            return x - self.down * soft_sum(x / self.down);
        }
        self.down * 0.5 + self.up * soft_sum(((x - self.len + self.up) / self.up).clamp(0.0, 1.0))
    }

    /// the moment at which so many have gone by
    fn when(&self, gone: f64) -> f64 {
        let (mut a, mut b) = (0.0, self.len);
        for _ in 0..40 {
            let m = 0.5 * (a + b);
            if self.gone(m) < gone { a = m } else { b = m }
        }
        b
    }
}

/// A transition: `rec` recorded frames from `start` on are shown in `len` frames of the video. In frames of the recording
/// and of the video, both have the same number of them in a second
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: usize,
    pub rec: usize,
    pub len: usize,
    /// The time stands still in the middle, `rec` is what is seen while it runs down and up. Takes at least twice as
    /// many frames of the video
    pub stop: bool,
}

#[derive(Clone, Debug)]
pub struct Clock {
    parts: Vec<Part>,
    /// frames per second of the recording and of the video
    pub fps: f32,
}

impl Default for Clock {
    fn default() -> Clock {
        Clock { parts: vec![], fps: FPS }
    }
}

impl Clock {
    /// `spans` in their order, one behind the other
    pub fn new(spans: &[Span]) -> Clock {
        let mut parts = vec![Part { video: 0.0, rec: 0.0, rate: 1.0, stop: None }];
        for s in spans {
            let video = s.start as f64 + parts.last().map_or(0.0, |p| p.video - p.rec);
            let stop = s.stop.then(|| Stop::new(s));
            parts.push(Part { video, rec: s.start as f64, rate: s.rec as f64 / s.len as f64, stop });
            parts.push(Part { video: video + s.len as f64, rec: (s.start + s.rec) as f64, rate: 1.0, stop: None });
        }
        Clock { parts, fps: FPS }
    }

    pub fn with_fps(self, fps: f32) -> Clock {
        Clock { fps, ..self }
    }

    /// Recorded moment of a moment of the video, both in frames, and how fast the time goes there
    pub fn exact(&self, video: f64) -> (f64, f64) {
        let i = self.parts.partition_point(|p| p.video <= video).max(1) - 1;
        let Some(p) = self.parts.get(i) else { return (video, 1.0) };
        let x = video - p.video;
        p.stop.as_ref().map_or((p.rec + x * p.rate, p.rate), |s| (p.rec + s.gone(x), s.speed(x)))
    }

    pub fn at(&self, video: f32) -> f32 {
        self.exact(video as f64).0 as f32
    }

    /// the recorded picture for a frame of the video
    pub fn frame(&self, video: usize) -> usize {
        self.exact(video as f64).0.round().max(0.0) as usize
    }

    /// the first moment of the video that shows a recorded moment
    pub fn video(&self, rec: f32) -> f32 {
        let rec = rec as f64;
        let i = self.parts.partition_point(|p| p.rec < rec).max(1) - 1;
        let Some(p) = self.parts.get(i) else { return rec as f32 };
        (p.video + p.stop.as_ref().map_or((rec - p.rec) / p.rate, |s| s.when(rec - p.rec))) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slower_and_faster() {
        let c = Clock::new(&[Span { start: 200, rec: 40, len: 50, stop: false }]);
        assert_eq!([0, 199, 200, 250, 251].map(|k| c.frame(k)), [0, 199, 200, 240, 241]);
        assert_eq!(c.at(225.0), 220.0);
        assert_eq!([50.0, 200.0, 220.0, 240.0, 250.0].map(|r| c.video(r)), [50.0, 200.0, 225.0, 250.0, 260.0]);
        assert_eq!(Clock::default().frame(7), 7);
        assert_eq!(Clock::default().video(7.0), 7.0);
    }

    #[test]
    fn time_stands_still_and_goes_on() {
        let c = Clock::new(&[Span { start: 100, rec: 18, len: 60, stop: true }, Span { start: 200, rec: 40, len: 50, stop: false }]);
        assert_eq!([0, 99, 100, 160, 161].map(|k| c.frame(k)), [0, 99, 100, 118, 119]);
        // it stands between running down and running up
        assert_eq!(c.exact(110.0), c.exact(130.0));
        assert_eq!(c.exact(120.0), (104.5, 0.0));
        // nothing jerks: neither the time nor its speed
        let mut last = c.exact(90.0);
        for i in 1..8000 {
            let now = c.exact(90.0 + i as f64 / 100.0);
            assert!((-1e-9..0.0101).contains(&(now.0 - last.0)) && (now.1 - last.1).abs() < 0.0025, "{i} {last:?} {now:?}");
            last = now;
        }
        assert!((c.video(102.0) - c.at(c.video(102.0)) - c.video(102.0) + 102.0).abs() < 1e-3);
        assert_eq!([100.0, 118.0, 200.0].map(|r| c.video(r)), [100.0, 160.0, 242.0]);
    }
}
