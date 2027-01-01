// The steps of a render: what is done, what is going on and how long it takes. The render names them through its sink
// (Ev::Plan, Ev::Step), the window keeps a `Steps` and draws it.
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepId {
    /// everything before the game: downloads, skins, the map for the light
    Prep,
    /// CS2 starts and loads the demo, then waits for the key
    Game,
    Rec,
    Light,
    Fx,
    Join,
    Music,
    Phone,
}

impl StepId {
    /// Goes clip by clip, not once for the whole render
    pub fn by_clip(self) -> bool {
        matches!(self, StepId::Rec | StepId::Light | StepId::Fx)
    }

    /// Share of the bar, about as the steps take on a usual render
    fn weight(self) -> f64 {
        match self {
            StepId::Prep | StepId::Game => 5.0,
            StepId::Rec => 45.0,
            StepId::Light => 15.0,
            StepId::Fx => 22.0,
            StepId::Join => 4.0,
            StepId::Music => 2.0,
            StepId::Phone => 8.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub steps: Vec<StepId>,
    /// recorded seconds of every clip
    pub clips: Vec<f64>,
}

/// What of the steps a render has besides the ones that are always there
#[derive(Debug, Clone, Copy, Default)]
pub struct Parts {
    /// made again from the recording that was kept, without the game
    pub reuse: bool,
    pub light: bool,
    pub join: bool,
    pub music: bool,
    pub phone: bool,
}

/// Whether clips of these moments (pieces of one share a number) become fewer files at the end
pub fn joins(groups: &[Option<u32>], merge: bool) -> bool {
    let pieces = groups.windows(2).any(|w| w[0].is_some() && w[0] == w[1]);
    groups.len() >= 2 && (merge || pieces)
}

impl Plan {
    pub fn new(clips: Vec<f64>, p: Parts) -> Self {
        use StepId::*;
        let all = [(Prep, true), (Game, !p.reuse), (Rec, !p.reuse), (Light, p.light), (Fx, true), (Join, p.join), (Music, p.music), (Phone, p.phone)];
        Plan { steps: all.into_iter().filter(|s| s.1).map(|s| s.0).collect(), clips }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ahead,
    Going,
    /// some clips are through it, the next one isn't here yet
    Between,
    Done,
    /// the render ended without it
    Skipped,
    /// the render broke off here
    Broken,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub id: StepId,
    pub state: State,
    /// the clip it's on; for `Between` the one it waits for
    pub clip: usize,
    /// how much of that clip is through, 0..1
    pub part: f32,
    spent: Duration,
    since: Option<Instant>,
}

impl Row {
    fn new(id: StepId) -> Self {
        Row { id, state: State::Ahead, clip: 0, part: 0.0, spent: Duration::ZERO, since: None }
    }

    /// Time of its own work, without waiting for clips
    pub fn spent(&self, now: Instant) -> Duration {
        self.spent + self.since.map_or(Duration::ZERO, |s| now.saturating_duration_since(s))
    }

    fn rest(&mut self, state: State, now: Instant) {
        self.spent = self.spent(now);
        self.since = None;
        self.state = state;
    }
}

#[derive(Debug, Clone)]
pub struct Steps {
    pub rows: Vec<Row>,
    pub clips: Vec<f64>,
    begun: Instant,
    ended: Option<Instant>,
}

impl Steps {
    pub fn new(plan: Plan, now: Instant) -> Self {
        let mut s = Steps { rows: plan.steps.into_iter().map(Row::new).collect(), clips: plan.clips, begun: now, ended: None };
        s.step(StepId::Prep, 0, 0.0, now);
        s
    }

    /// The plan got more exact: what is already going on stays
    pub fn replan(&mut self, plan: Plan) {
        self.rows = plan.steps.into_iter().map(|id| self.rows.iter().find(|r| r.id == id).cloned().unwrap_or_else(|| Row::new(id))).collect();
        self.clips = plan.clips;
    }

    fn units(&self, id: StepId) -> usize {
        if id.by_clip() { self.clips.len().max(1) } else { 1 }
    }

    /// `part` of the clip is through; 1 ends the clip, and with the last one the step
    pub fn step(&mut self, id: StepId, clip: usize, part: f32, now: Instant) {
        let units = self.units(id);
        let Some(r) = self.rows.iter_mut().find(|r| r.id == id) else { return };
        // a second try of the encoder starts from nothing, the bar doesn't
        if self.ended.is_some() || r.state == State::Done || clip < r.clip {
            return;
        }
        let part = part.clamp(0.0, 1.0);
        r.part = if clip == r.clip { r.part.max(part) } else { part };
        r.clip = clip.min(units - 1);
        if part < 1.0 {
            r.state = State::Going;
            r.since.get_or_insert(now);
        } else if r.clip + 1 >= units {
            r.rest(State::Done, now);
        } else {
            (r.clip, r.part) = (r.clip + 1, 0.0);
            r.rest(State::Between, now);
        }
    }

    /// The video is ready, or the render broke off
    pub fn end(&mut self, ok: bool, now: Instant) {
        if self.ended.is_some() {
            return;
        }
        self.ended = Some(now);
        for r in &mut self.rows {
            let state = match r.state {
                State::Done => continue,
                State::Ahead => State::Skipped,
                _ if ok => State::Done,
                State::Going => State::Broken,
                s => s,
            };
            r.rest(state, now);
        }
    }

    pub fn ended(&self) -> bool {
        self.ended.is_some()
    }

    /// Time of the whole render so far
    pub fn total(&self, now: Instant) -> Duration {
        self.ended.unwrap_or(now).saturating_duration_since(self.begun)
    }

    /// Recorded seconds that are through this step, and of how many
    pub fn secs(&self, r: &Row) -> (f64, f64) {
        let all = self.clips.iter().sum();
        if r.state == State::Done {
            return (all, all);
        }
        (self.clips.iter().take(r.clip).sum::<f64>() + self.clips.get(r.clip).copied().unwrap_or(0.0) * r.part as f64, all)
    }

    /// 0..1 of the step
    pub fn share(&self, r: &Row) -> f64 {
        match (r.state, r.id.by_clip()) {
            (State::Done, _) => 1.0,
            (_, false) => r.part as f64,
            _ => {
                let (got, all) = self.secs(r);
                if all > 0.0 { got / all } else { 0.0 }
            }
        }
    }

    /// How much longer the step works, by its own speed; None while there is nothing to judge by
    pub fn left(&self, r: &Row, now: Instant) -> Option<Duration> {
        let (share, spent) = (self.share(r), r.spent(now).as_secs_f64());
        (r.state == State::Going && share >= 0.08 && spent >= 4.0).then(|| Duration::from_secs_f64(spent * (1.0 - share) / share))
    }

    /// 0..100 of the whole render
    pub fn percent(&self) -> f32 {
        let all: f64 = self.rows.iter().map(|r| r.id.weight()).sum();
        let got: f64 = self.rows.iter().map(|r| r.id.weight() * self.share(r)).sum();
        if all > 0.0 { (got / all * 100.0) as f32 } else { 0.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t0: Instant, s: u64) -> Instant {
        t0 + Duration::from_secs(s)
    }

    #[test]
    fn a_render_with_two_clips() {
        let t = Instant::now();
        let mut s = Steps::new(Plan::new(vec![5.0, 15.0], Parts { light: true, music: true, ..Default::default() }), t);
        use StepId::*;
        assert_eq!(s.rows.iter().map(|r| r.id).collect::<Vec<_>>(), [Prep, Game, Rec, Light, Fx, Music]);
        let row = |s: &Steps, id| s.rows.iter().find(|r| r.id == id).unwrap().clone();
        assert_eq!(row(&s, Prep).state, State::Going);
        s.step(Prep, 0, 1.0, at(t, 40));
        s.step(Game, 0, 0.0, at(t, 40));
        assert_eq!(row(&s, Prep).spent(at(t, 90)).as_secs(), 40);
        s.step(Game, 0, 1.0, at(t, 100));
        s.step(Rec, 0, 0.5, at(t, 100));
        // the second clip is being recorded while the first gets its light
        s.step(Rec, 1, 0.0, at(t, 120));
        s.step(Light, 0, 0.2, at(t, 120));
        assert_eq!((row(&s, Rec).state, row(&s, Light).state), (State::Going, State::Going));
        assert_eq!(s.secs(&row(&s, Rec)), (5.0, 20.0));
        assert_eq!(s.left(&row(&s, Rec), at(t, 120)).unwrap().as_secs(), 60);
        s.step(Light, 0, 1.0, at(t, 130));
        let l = row(&s, Light);
        assert_eq!((l.state, l.clip, l.spent(at(t, 500)).as_secs()), (State::Between, 1, 10));
        assert!(s.left(&l, at(t, 500)).is_none());
        // neither an old clip nor a second try takes anything back
        let before = s.percent();
        s.step(Light, 0, 0.3, at(t, 131));
        s.step(Rec, 1, 0.6, at(t, 140));
        s.step(Rec, 1, 0.1, at(t, 141));
        assert!(s.percent() > before && row(&s, Rec).part == 0.6);
        s.step(Rec, 1, 1.0, at(t, 150));
        assert_eq!(row(&s, Rec).state, State::Done);
        s.end(true, at(t, 200));
        assert_eq!((row(&s, Light).state, row(&s, Music).state), (State::Done, State::Skipped));
        assert_eq!(s.total(at(t, 900)).as_secs(), 200);
    }

    #[test]
    fn a_broken_render_shows_where() {
        let t = Instant::now();
        let mut s = Steps::new(Plan::new(vec![5.0], Parts::default()), t);
        s.step(StepId::Prep, 0, 1.0, t);
        s.step(StepId::Game, 0, 0.0, t);
        s.replan(Plan::new(vec![6.0], Parts { phone: true, ..Default::default() }));
        s.end(false, at(t, 9));
        assert_eq!(s.rows.iter().map(|r| r.state).collect::<Vec<_>>(), [State::Done, State::Broken, State::Skipped, State::Skipped, State::Skipped]);
        assert_eq!(s.rows[1].spent(at(t, 99)).as_secs(), 9);
    }

    #[test]
    fn joining_is_a_step_only_when_there_is_something_to_join() {
        assert!(!joins(&[None], true) && !joins(&[None, None], false) && !joins(&[Some(1), Some(2)], false));
        assert!(joins(&[None, None], true) && joins(&[Some(1), Some(1)], false));
    }

    #[test]
    fn nothing_is_left_out_of_the_percents() {
        let t = Instant::now();
        let p = Plan::new(vec![1.0, 2.0], Parts { light: true, join: true, music: true, phone: true, reuse: true });
        assert!(!p.steps.contains(&StepId::Game) && !p.steps.contains(&StepId::Rec));
        let mut s = Steps::new(p.clone(), t);
        for id in p.steps {
            s.step(id, 0, 1.0, t);
            s.step(id, 1, 1.0, t);
        }
        assert!((s.percent() - 100.0).abs() < 0.01);
    }
}
