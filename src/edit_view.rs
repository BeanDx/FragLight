// Edit card on the Effects step, next to the Pixel world: one moment before and after with a divider that
// follows the mouse, the switch and the parts of the edit. The preview is JPEG frames in a row
// (assets/edit.mjpg), the plain picture above the edited one, made with the render's own filters.
use crate::pixel_view::{Marks, Pair, RADIUS, decode, split_frames};
use crate::{ACC, App, DIM, H, LINE_HI, MONO, MONO_B, Msg, TEXT, blocking, ca, col, mix};
use iced::widget::canvas::Canvas;
use iced::widget::image::Handle;
use iced::widget::{column, container, mouse_area, row, stack, text};
use iced::{Background, Border, Color, Element, Length, Subscription, Task, mouse};
use std::ops::Range;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const FPS: f32 = 30.0;
const TICK: Duration = Duration::from_millis(33);
static DATA: &[u8] = include_bytes!("../assets/edit.mjpg");
static FRAMES: LazyLock<Vec<Range<usize>>> = LazyLock::new(|| split_frames(DATA));

// switches: H::Switch(..)
const SW_ON: u8 = 70;
const SW_PART: u8 = 71; // +i

#[derive(Debug, Clone)]
pub enum EdMsg {
    Tick(Instant),
    Shot(usize, Option<(Handle, Handle)>),
    /// the divider follows the cursor: 0..1 of the width, None once it has left
    Move(Option<f32>),
    On(bool),
    Part(u8, bool),
}

#[derive(Default)]
pub struct EdUi {
    /// frame, the plain picture and the edited one
    shot: Option<(usize, Handle, Handle)>,
    decoding: bool,
    last: Option<Instant>,
    /// seconds the preview has been running
    clock: f32,
    held: bool,
    /// where the divider is, 0..1
    split: Option<f32>,
}

impl App {
    /// The preview runs only while it's on screen; in the background it just gets its first frame
    pub(crate) fn ed_sub(&self) -> Option<Subscription<Msg>> {
        (self.look_shown() && (self.focused || self.ed.shot.is_none())).then(|| iced::time::every(TICK).map(|t| Msg::Ed(EdMsg::Tick(t))))
    }

    pub(crate) fn ed_update(&mut self, m: EdMsg) -> Task<Msg> {
        let ed = &mut self.ed;
        match m {
            EdMsg::Tick(t) => {
                let dt = ed.last.map_or(0.0, |l| t.saturating_duration_since(l).as_secs_f32()).min(0.2);
                ed.last = Some(t);
                ed.clock += dt;
                // idle: sways while the edit is off, the whole picture is edited once it's on
                if !ed.held {
                    let to = if self.clip.fx.edit_fx { 0.0 } else { 0.5 - 0.3 * (ed.clock * 0.9).sin() };
                    let at = ed.split.unwrap_or(0.5);
                    ed.split = Some(at + (to - at) * (1.0 - (-dt * 7.0).exp()));
                }
                let k = (ed.clock * FPS) as usize % FRAMES.len().max(1);
                if ed.decoding || FRAMES.is_empty() || ed.shot.as_ref().is_some_and(|s| s.0 == k) {
                    return Task::none();
                }
                ed.decoding = true;
                return Task::perform(blocking(move || decode(&DATA[FRAMES[k].clone()])), move |p| Msg::Ed(EdMsg::Shot(k, p)));
            }
            EdMsg::Shot(k, pair) => {
                ed.decoding = false;
                if let Some((a, b)) = pair {
                    ed.shot = Some((k, a, b));
                }
            }
            EdMsg::Move(x) => {
                ed.held = x.is_some();
                if x.is_some() {
                    ed.split = x;
                }
            }
            EdMsg::On(on) => {
                // clicked on the picture: let it show the result instead of holding the divider at the cursor
                ed.held = false;
                self.clip.fx.edit_fx = on;
                self.save_clip(Some((SW_ON, on)));
            }
            EdMsg::Part(i, on) => {
                let fx = &mut self.clip.fx;
                *[&mut fx.edit_side, &mut fx.edit_hit, &mut fx.edit_bars, &mut fx.edit_color, &mut fx.edit_fly, &mut fx.edit_words][i as usize] = on;
                self.save_clip(Some((SW_PART + i, on)));
            }
        }
        Task::none()
    }

    #[cfg(test)]
    pub(crate) fn ed_first_frame(&mut self) {
        let (a, b) = decode(&DATA[FRAMES[0].clone()]).unwrap();
        self.ed.shot = Some((0, a, b));
    }

    fn ed_preview(&self) -> Element<'_, Msg> {
        let Some((_, plain, edited)) = &self.ed.shot else {
            return container(text(t!("loading the preview...")).font(MONO).size(12).color(col(DIM))).center(Length::Fill).style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.3))),
                border: Border { color: col(LINE_HI), width: 1.0, radius: RADIUS.into() },
                ..Default::default()
            }).into();
        };
        let on = self.clip.fx.edit_fx;
        let split = self.ed.split.unwrap_or(0.5);
        let pic = Canvas::new(Pair { plain: plain.clone(), pixel: edited.clone(), split }).width(Length::Fill).height(Length::Fill);
        let marks = Canvas::new(Marks { split, on: self.ease((2, H::Switch(SW_ON)), on, 0.4), name: t!("edit"), heart: false, moved: |x| Msg::Ed(EdMsg::Move(x)) })
            .width(Length::Fill)
            .height(Length::Fill);
        mouse_area(stack![pic, marks]).on_press(Msg::Ed(EdMsg::On(!on))).interaction(mouse::Interaction::Pointer).into()
    }

    pub(crate) fn edit_card(&self) -> Element<'_, Msg> {
        let on = self.clip.fx.edit_fx;
        self.look_card(
            Some(self.ed_preview()),
            text(t!("Edit")).font(crate::HEAD).size(20).color(Color::WHITE).into(),
            t!("The clip is cut like an edit: a flight into your head, the lyrics on the walls of the map, the last kill once more from the side in slow motion, cinema bars and cold color."),
            self.switch(SW_ON, on, t!("Record as an edit"), t!("A click on the picture works too"), Msg::Ed(EdMsg::On(!on))),
            self.ease((3, H::Switch(SW_ON)), on, 0.4),
        )
    }

    pub(crate) fn edit_parts(&self) -> Element<'_, Msg> {
        let fx = &self.clip.fx;
        let part = |i: u8, v: bool, label: &'static str, hint: &'static str| self.switch(SW_PART + i, v, label, hint, Msg::Ed(EdMsg::Part(i, !v)));
        let left = column![
            part(0, fx.edit_side, t!("Kill from the side"), t!("The last kill once more in slow motion")),
            part(1, fx.edit_hit, t!("Hit on the kill"), t!("The shot jumps closer and the colors split")),
        ]
        .spacing(2);
        let mid = column![
            part(2, fx.edit_bars, t!("Cinema bars"), t!("On the flight and on the last kill")),
            part(3, fx.edit_color, t!("Cold color"), t!("Blue shadows, soft glow, darker corners")),
        ]
        .spacing(2);
        let right = column![
            part(4, fx.edit_fly, t!("Camera flight"), t!("At the start, right into your head")),
            part(5, fx.edit_words, t!("Song lyrics"), if self.clip.music.is_some() { t!("On the walls of the map, one word on a kill") } else { t!("Pick a track in the Sound step") }),
        ]
        .spacing(2);
        self.look_parts(SW_ON, fx.edit_fx, t!("Edit: what's in it"), crate::equal::equal(vec![left.into(), mid.into(), right.into()], 32.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_whole() {
        assert!(FRAMES.len() > 60, "{}", FRAMES.len());
        assert!(decode(&DATA[FRAMES[0].clone()]).is_some() && decode(&DATA[FRAMES[FRAMES.len() - 1].clone()]).is_some());
    }
}
