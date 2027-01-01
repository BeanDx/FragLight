// The render reports progress through a Sink and the window shows it however it likes.
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Ev {
    /// 0..100
    Progress(f32),
    /// the steps ahead; comes again when they are known better
    Plan(super::steps::Plan),
    /// a step is at this clip, and how much of the clip is through (1: all of it)
    Step(super::steps::StepId, usize, f32),
    Warning(String),
    Error(String),
    Done(String),
    /// hint over the game; None hides it
    Overlay(Option<(super::overlay::OverlayState, super::overlay::Rect)>),
    Toast(super::toast::ToastData),
    /// short notification (game crash and the like)
    Note(super::toast::ToastNote),
    /// download: what, MB done, MB total (0 when unknown)
    Download(String, f64, f64),
}

pub type Sink = Arc<dyn Fn(Ev) + Send + Sync>;

pub trait Payload {
    fn into_ev(self, name: &str) -> Ev;
}
impl Payload for f32 {
    fn into_ev(self, _: &str) -> Ev {
        Ev::Progress(self)
    }
}
impl Payload for String {
    fn into_ev(self, name: &str) -> Ev {
        match name {
            "render-warning" => Ev::Warning(self),
            "render-done" => Ev::Done(self),
            _ => Ev::Error(self),
        }
    }
}
impl Payload for &str {
    fn into_ev(self, name: &str) -> Ev {
        self.to_string().into_ev(name)
    }
}
impl Payload for (f64, f64) {
    fn into_ev(self, name: &str) -> Ev {
        Ev::Download(name.trim_end_matches("-progress").to_string(), self.0, self.1)
    }
}
impl Payload for (&str, f64, f64) {
    fn into_ev(self, _: &str) -> Ev {
        Ev::Download(self.0.to_string(), self.1, self.2)
    }
}

pub fn emit(app: &Sink, name: &str, v: impl Payload) {
    app(v.into_ev(name));
}
