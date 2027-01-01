// The course of a render under its button: percents, the steps one under another with their time, and bars cut by clips
use crate::{ACC, App, DIM, H, HEAD, LINE, LINE_HI, MONO, Msg, TEAL, TEXT, UI_M, ca, col, mix};
use clipforge_core::rec::steps::{Row, State, StepId, Steps};
use iced::widget::{Space, column, container, row, space, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Shadow, Vector};
use std::time::Duration;

const AMBER: u32 = 0xffc857;
const RED: u32 = 0xff6b81;
/// more clips than that are one bar: the pieces would be thinner than the gaps
const PIECES: usize = 24;

/// 1:05, 1:02:05
pub(crate) fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// Rounded, as it is a guess: 1:20, 0:15
fn about(d: Duration) -> String {
    let s = d.as_secs().max(5);
    let by = if s > 60 { 10 } else { 5 };
    clock(Duration::from_secs(s.div_ceil(by) * by))
}

impl App {
    fn step_name(&self, id: StepId) -> &'static str {
        match id {
            StepId::Prep => t!("Getting ready"),
            StepId::Game => t!("Starting CS2"),
            StepId::Rec => t!("Recording in the game"),
            StepId::Light => t!("New light"),
            StepId::Fx if self.clip.blur => t!("Blur and effects"),
            StepId::Fx => t!("Effects and encoding"),
            StepId::Join => t!("Joining the clips"),
            StepId::Music => t!("Music"),
            StepId::Phone => t!("Copy for the phone"),
        }
    }

    /// The game waits for the key to be pressed
    fn key_wanted(&self) -> Option<&str> {
        self.rend.overlay.as_ref().filter(|o| o.phase == "wait").map(|o| o.key.as_str())
    }

    /// What is going on inside the step, in a few words
    fn step_note(&self, s: &Steps, r: &Row) -> String {
        let n = s.clips.len();
        match (r.state, r.id) {
            (State::Going, StepId::Prep) => self.prep_note(),
            (State::Going, StepId::Game) => match self.key_wanted() {
                Some(key) => t!("The demo is loaded: press {key} in the game", key),
                None => t!("the game opens and loads the demo").into(),
            },
            (State::Going, StepId::Rec) => {
                let all = s.clips.get(r.clip).copied().unwrap_or(0.0);
                let secs = t!("{got} of {all} s", got = format!("{:.0}", all * r.part as f64), all = format!("{all:.0}"));
                if n > 1 { format!("{} · {secs}", t!("clip {i} of {n}", i = r.clip + 1, n)) } else { secs }
            }
            (State::Going, StepId::Light | StepId::Fx) => {
                let p = format!("{:.0}%", r.part * 100.0);
                if n > 1 { format!("{} · {p}", t!("clip {i} of {n}", i = r.clip + 1, n)) } else { p }
            }
            (State::Going, StepId::Join | StepId::Phone) if r.part > 0.0 => format!("{:.0}%", r.part * 100.0),
            (State::Between, _) => t!("{i} of {n} ready, waiting for the next clip", i = r.clip, n),
            (State::Broken, _) => t!("stopped here").into(),
            _ => String::new(),
        }
    }

    fn prep_note(&self) -> String {
        let r = &self.rend;
        match &r.download {
            Some((what, got, total)) if *total > 0.0 => t!("downloading {what}: {got} / {total} MB", what, got = format!("{got:.1}"), total = format!("{total:.1}")),
            Some((what, got, _)) => t!("downloading {what}: {got} MB", what, got = format!("{got:.1}")),
            None => r.stage.clone(),
        }
    }

    /// Percents, what is going on now and for how long
    pub(crate) fn steps_head<'a>(&'a self, s: &Steps, stop: Element<'a, Msg>) -> Element<'a, Msg> {
        let now: Vec<&str> = s.rows.iter().filter(|r| r.state == State::Going).map(|r| self.step_name(r.id)).collect();
        let (title, color) = if self.rend.stop_asked() {
            (self.rend.stage.clone(), TEXT)
        } else if let Some(key) = self.key_wanted() {
            (t!("The demo is loaded: press {key} in the game", key), AMBER)
        } else {
            (now.join(" · "), TEXT)
        };
        row![
            text(format!("{:.0}%", s.percent().floor())).font(HEAD).size(30).color(Color::WHITE).width(104),
            column![
                text(title).font(UI_M).size(14.5).color(col(color)),
                text(t!("running for {time}", time = clock(s.total(self.now)))).font(MONO).size(12).color(col(DIM)),
            ]
            .spacing(4)
            .width(Length::Fill),
            stop,
        ]
        .spacing(14)
        .align_y(Alignment::Center)
        .into()
    }

    pub(crate) fn steps_list<'a>(&self, s: &Steps) -> Element<'a, Msg> {
        let last = s.rows.len().saturating_sub(1);
        let mut list = column![];
        for (i, r) in s.rows.iter().enumerate() {
            let key = H::Rn(1000 + r.id as u32);
            let on = self.ease((2, key), r.state == State::Going, 0.35);
            let done = self.ease((3, key), r.state == State::Done, 0.45);
            let open = self.ease((4, key), matches!(r.state, State::Going | State::Between), 0.35);
            let wait = r.id == StepId::Game && r.state == State::Going && self.key_wanted().is_some();
            let accent = if wait { AMBER } else { ACC };
            // the glow of the step that is going on breathes slowly
            let breath = 0.5 + 0.5 * (s.total(self.now).as_secs_f32() * 2.4).sin();

            let mark = match r.state {
                State::Done => text("✓").size(11).font(crate::MONO_B).color(mix(ca(TEAL, 0.0), col(0x0d1a17), done)),
                State::Broken => text("×").size(13).font(crate::MONO_B).color(col(0x22090e)),
                _ => text(""),
            };
            let broken = r.state == State::Broken;
            let dot = container(mark).center_x(18).center_y(18).style(move |_| {
                let fill = if broken { col(RED) } else { mix(ca(accent, 0.9 * on), col(TEAL), done) };
                container::Style {
                    background: Some(Background::Color(fill)),
                    border: Border { color: if broken { col(RED) } else { mix(mix(col(LINE_HI), col(accent), on.max(open * 0.7)), col(TEAL), done) }, width: 1.5, radius: 9.0.into() },
                    shadow: Shadow { color: ca(accent, on * (0.25 + 0.45 * breath)), offset: Vector::ZERO, blur_radius: 6.0 + 8.0 * breath },
                    ..Default::default()
                }
            });
            // the thread between the dots turns green behind what is done
            let thread = container(Space::new()).width(2).height(Length::Fill).style(move |_| container::Style {
                background: Some(Background::Color(mix(col(LINE_HI), ca(TEAL, 0.55), done))),
                border: Border { radius: 1.0.into(), ..Default::default() },
                ..Default::default()
            });
            let rail = if i == last { column![dot] } else { column![dot, thread] }.spacing(3).width(18).height(Length::Fill).align_x(Alignment::Center);

            let quiet = matches!(r.state, State::Ahead | State::Skipped);
            let name = text(self.step_name(r.id)).font(UI_M).size(13.5).color(if quiet { ca(DIM, 0.75) } else { mix(col(TEXT), Color::WHITE, on) });
            let note = text(self.step_note(s, r)).size(12.5).color(if wait { col(AMBER) } else if broken { col(RED) } else { col(DIM) });
            let time = match r.state {
                State::Ahead => String::new(),
                State::Skipped => "—".into(),
                _ => clock(r.spent(self.now)),
            };
            let left = s.left(r, self.now).map(|d| t!("about {time} left", time = about(d))).unwrap_or_default();
            let line = row![
                name,
                container(note).width(Length::Fill).clip(true),
                text(left).font(MONO).size(11.5).color(col(ACC)),
                text(time).font(MONO).size(12).color(if r.state == State::Going { col(TEXT) } else { col(DIM) }).width(54).align_x(Alignment::End),
            ]
            .spacing(12)
            .height(18)
            .align_y(Alignment::Center);

            let mut body = column![line];
            if open > 0.0 && (r.id.by_clip() || (r.part > 0.0 && matches!(r.id, StepId::Join | StepId::Phone))) {
                body = body.push(crate::reveal::reveal(container(bars(s, r)).padding(Padding { top: 8.0, ..Padding::ZERO }), open));
            }
            let gap = if i == last { 0.0 } else { 14.0 };
            list = list.push(row![rail, container(body).width(Length::Fill).padding(Padding { bottom: gap, ..Padding::ZERO })].spacing(12).height(Length::Shrink));
        }
        list.into()
    }

    /// The card of a render that is over: what the time went to
    pub(crate) fn steps_over<'a>(&self, s: &Steps) -> Element<'a, Msg> {
        frame(
            column![
                row![
                    text(t!("What the time went to")).font(UI_M).size(14).color(col(TEXT)),
                    space::horizontal(),
                    text(clock(s.total(self.now))).font(crate::MONO_B).size(13).color(Color::WHITE),
                ]
                .align_y(Alignment::Center),
                self.steps_list(s),
            ]
            .spacing(14),
        )
    }
}

pub(crate) fn frame<'a>(body: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
    container(body)
        .padding([16, 18])
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(crate::white(0.02))),
            border: Border { color: col(LINE), width: 1.0, radius: 14.0.into() },
            ..Default::default()
        })
        .into()
}

/// One bar, or a piece for every clip, as long as the clip is
fn bars<'a>(s: &Steps, r: &Row) -> Element<'a, Msg> {
    if !r.id.by_clip() || s.clips.len() < 2 || s.clips.len() > PIECES {
        return piece(s.share(r) as f32, Length::Fill);
    }
    row(s.clips.iter().enumerate().map(|(i, secs)| {
        let p = if i < r.clip { 1.0 } else if i == r.clip { r.part } else { 0.0 };
        piece(p, Length::FillPortion((secs * 10.0).clamp(10.0, 6000.0) as u16))
    }))
    .spacing(4)
    .into()
}

fn piece<'a>(p: f32, w: Length) -> Element<'a, Msg> {
    let p = p.clamp(0.0, 1.0);
    let full = container(Space::new()).height(4).style(|_| container::Style {
        background: Some(crate::grad(1.0)),
        border: Border { radius: 2.0.into(), ..Default::default() },
        ..Default::default()
    });
    let mut r = row![];
    if p > 0.0 {
        r = r.push(full.width(Length::FillPortion((p * 1000.0) as u16 + 1)));
    }
    if p < 1.0 {
        r = r.push(Space::new().height(4).width(Length::FillPortion(((1.0 - p) * 1000.0) as u16 + 1)));
    }
    container(r)
        .width(w)
        .height(4)
        .style(|_| container::Style {
            background: Some(Background::Color(col(LINE_HI))),
            border: Border { radius: 2.0.into(), ..Default::default() },
            ..Default::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipforge_core::rec::steps::{Parts, Plan};
    use iced::advanced::renderer::{Headless, Style};
    use iced::{Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use std::time::Instant;

    #[test]
    fn times_are_short() {
        let s = Duration::from_secs;
        assert_eq!([clock(s(5)), clock(s(65)), clock(s(3725))], ["0:05", "1:05", "1:02:05"]);
        assert_eq!([about(s(1)), about(s(41)), about(s(73))], ["0:05", "0:45", "1:20"]);
    }

    /// A render from its start to its end. CLIPFORGE_LOOK=<folder> also saves pictures
    #[test]
    fn a_render_tells_what_it_does() {
        use clipforge_core::rec::overlay::OverlayState;
        let out = std::env::var("CLIPFORGE_LOOK").ok();
        if out.is_some() {
            clipforge_core::i18n::set(clipforge_core::i18n::Lang::Ru);
        }
        let mut app = App::new().0;
        app.clip = Default::default();
        app.clip.blur = true;
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let t = Instant::now();
        let at = |s: u64| t + Duration::from_secs(s);
        app.rend.running = true;
        app.rend.stage = t!("repainting demo...").into();
        app.rend.steps = Some(Steps::new(Plan::new(vec![4.5, 15.6, 9.0], Parts { light: true, join: true, music: true, phone: true, reuse: false }), t));
        let phase = |p: &'static str| Some(OverlayState { phase: p, key: "F10".into(), title: String::new(), clip: 1, total: 3, pct: 0.0 });
        let mut seen = Vec::new();
        for (name, now) in [("prep", 20), ("wait", 130), ("rec", 190), ("fx", 330), ("done", 420)] {
            {
                let s = app.rend.steps.as_mut().unwrap();
                match name {
                    "wait" => {
                        s.step(StepId::Prep, 0, 1.0, at(42));
                        s.step(StepId::Game, 0, 0.0, at(42));
                        app.rend.overlay = phase("wait");
                    }
                    "rec" => {
                        s.step(StepId::Game, 0, 1.0, at(135));
                        s.step(StepId::Rec, 0, 0.0, at(135));
                        s.step(StepId::Rec, 1, 0.58, at(160));
                        s.step(StepId::Light, 0, 1.0, at(185));
                        s.step(StepId::Fx, 0, 0.4, at(186));
                        app.rend.overlay = phase("rec");
                    }
                    "fx" => {
                        s.step(StepId::Rec, 2, 1.0, at(290));
                        s.step(StepId::Light, 1, 0.0, at(280));
                        s.step(StepId::Light, 1, 1.0, at(310));
                        s.step(StepId::Fx, 0, 1.0, at(200));
                        s.step(StepId::Fx, 1, 0.0, at(310));
                        s.step(StepId::Fx, 1, 0.7, at(330));
                        app.rend.overlay = None;
                    }
                    "done" => {
                        for id in [StepId::Light, StepId::Fx] {
                            s.step(id, 2, 0.5, at(350));
                            s.step(id, 2, 1.0, at(372));
                        }
                        for id in [StepId::Join, StepId::Music, StepId::Phone] {
                            s.step(id, 0, 0.5, at(380));
                            s.step(id, 0, 1.0, at(395));
                        }
                        s.end(true, at(400));
                        app.rend.running = false;
                    }
                    _ => {}
                }
            }
            app.now = at(now);
            let _ = app.render_controls();
            app.now += Duration::from_millis(900);
            let (w, h) = (1100u32, 560u32);
            let mut ui = UserInterface::build(iced::widget::scrollable(container(app.render_controls()).padding(20)), Size::new(w as f32, h as f32), Cache::new(), &mut r);
            ui.draw(&mut r, &iced::Theme::Dark, &Style { text_color: col(TEXT) }, mouse::Cursor::Unavailable);
            let px = r.screenshot(Size::new(w, h), 1.0, col(crate::PANEL));
            if let Some(o) = &out {
                ::image::RgbaImage::from_raw(w, h, px.clone()).unwrap().save(format!("{o}/steps_{name}.png")).unwrap();
            }
            let s = app.rend.steps.as_ref().unwrap();
            seen.push((s.percent(), s.rows.iter().map(|r| app.step_note(s, r)).collect::<Vec<_>>()));
        }
        assert!(seen.windows(2).all(|w| w[0].0 < w[1].0), "{seen:?}");
        assert!(seen[1].1[1].contains("F10"));
        assert!(seen[2].1[2].contains('2') && seen[2].1[2].contains('9') && !seen[2].1[3].is_empty(), "{:?}", seen[2].1);
        assert!(seen[4].1.iter().all(String::is_empty));
    }
}
