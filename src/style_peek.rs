// Moving previews of the transitions: they float over the buttons of the styles and glide from one to the next, and
// play in the card of a switch while the mouse is on it.
// The pictures are JPEG frames in a row (assets/styles.mjpg), every style on the same moment. Only the frame
// that is on screen is unpacked, and nothing runs while the mouse is somewhere else.
// The switches of the light have previews of the same kind (assets/light.mjpg): a line goes over the picture, on its left
// is what was there before.
use crate::csgo_view::STYLES;
use crate::pixel_view::split_frames;
use crate::{ACC, App, DIM, LINE_HI, Msg, UI, UI_M, blocking, ca, col, fade};
use clipforge_core::csgo::Style;
use iced::advanced::image::{Handle, Image, Renderer as _};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::text::{self, Renderer as _};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::{Background, Border, Color, Element, Event, Length, Pixels, Point, Rectangle, Renderer, Shadow, Size, Subscription, Task, Theme, Vector, window};
use std::ops::Range;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const FPS: f32 = 30.0;
const TICK: Duration = Duration::from_millis(33);
static DATA: &[u8] = include_bytes!("../assets/styles.mjpg");
static FRAMES: LazyLock<Vec<Range<usize>>> = LazyLock::new(|| split_frames(DATA));
/// Frames of every style, in the order of the buttons
const COUNT: [usize; STYLES.len()] = [71, 71, 50, 56, 51, 58];

const PIC: Size = Size::new(400.0, 224.0);

static LIGHT: &[u8] = include_bytes!("../assets/light.mjpg");
static LIGHT_FRAMES: LazyLock<Vec<Range<usize>>> = LazyLock::new(|| split_frames(LIGHT));
const LIGHT_COUNT: [usize; 2] = [124, 120];
const LIGHT_PIC: Size = Size::new(480.0, 270.0);
/// Numbers of their previews, after the ones of the styles
pub(crate) const REAL_LIGHT: usize = COUNT.len() + 1;
pub(crate) const AFTER_RAIN: usize = COUNT.len() + 2;
const PAD: f32 = 8.0;
/// Distance to the button
const GAP: f32 = 10.0;
/// Distance to the edges of the window
const EDGE: f32 = 8.0;

/// Where the preview goes and how big it is: over the button, under it if there is no room, and smaller where neither
/// side has enough of it. `at`: middle of the top edge of the button, `words`: height of what is under the picture
fn place(at: Point, height: f32, size: Size, words: f32, window: Size) -> Rectangle {
    let rest = 2.0 * PAD + words;
    let (above, below) = (at.y - GAP - EDGE, window.height - at.y - height - GAP - EDGE);
    let full = size.height + rest;
    let over = above >= full || (below < full && above >= below);
    let room = if over { above } else { below };
    // a picture smaller than this is of no use: then it covers a part of the button
    let k = ((room - rest) / size.height).max(0.45).min((window.height - 2.0 * EDGE - rest) / size.height).min((window.width - 2.0 * EDGE - 2.0 * PAD) / size.width).clamp(0.1, 1.0);
    let panel = Size::new((size.width * k).round() + 2.0 * PAD, (size.height * k).round() + rest);
    let fit = |v: f32, len: f32, all: f32| v.min(all - len - EDGE).max(EDGE);
    let y = if over { at.y - GAP - panel.height } else { at.y + height + GAP };
    Rectangle::new(Point::new(fit(at.x - panel.width / 2.0, panel.width, window.width).round(), fit(y, panel.height, window.height)), panel)
}

#[derive(Debug, Clone)]
pub enum PeekMsg {
    /// the mouse came to a button (0 is "different ones") or left them
    Over(Option<usize>),
    /// the mouse left this one
    Left(usize),
    /// the mouse came to the card of a switch (its number and transition) or left it
    Card(usize, Option<Style>),
    Tick(Instant),
    Shot(usize, Option<Handle>),
}

#[derive(Default)]
pub struct Peek {
    /// button under the mouse and since when
    over: Option<(usize, Instant)>,
    /// it is the card of this switch, not a button
    card: Option<usize>,
    /// frame of all and its picture. It stays while the preview fades out
    shot: Option<(usize, Handle)>,
    decoding: bool,
}

/// The first frame and the number of frames that a button shows: "different ones" shows all styles in turn
fn frames(button: usize) -> (usize, usize) {
    match button {
        0 => (0, COUNT.iter().sum()),
        REAL_LIGHT => (COUNT.iter().sum(), LIGHT_COUNT[0]),
        AFTER_RAIN => (COUNT.iter().sum::<usize>() + LIGHT_COUNT[0], LIGHT_COUNT[1]),
        i => (COUNT[..i - 1].iter().sum(), COUNT[i - 1]),
    }
}

/// Place of a style in the row of buttons
pub(crate) fn button(s: Style) -> usize {
    STYLES.iter().position(|x| x.0 == s).map_or(0, |i| i + 1)
}

/// A picture from the middle of every transition
static STILLS: LazyLock<Vec<Option<Handle>>> = LazyLock::new(|| (1..=COUNT.len()).map(|i| decode(frames(i).0 + frames(i).1 * 42 / 100)).collect());

fn decode(k: usize) -> Option<Handle> {
    let jpeg = match FRAMES.get(k) {
        Some(r) => &DATA[r.clone()],
        None => &LIGHT[LIGHT_FRAMES.get(k - FRAMES.len())?.clone()],
    };
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?.into_rgba8();
    Some(Handle::from_rgba(img.width(), img.height(), img.into_raw()))
}

impl App {
    pub(crate) fn peek_sub(&self) -> Option<Subscription<Msg>> {
        let here = match self.cg.peek.over {
            Some((REAL_LIGHT | AFTER_RAIN, _)) => self.tab == crate::tab::DEMO,
            Some(_) => self.tab == crate::tab::CSGO,
            None => false,
        };
        (here && self.focused).then(|| iced::time::every(TICK).map(|t| Msg::Peek(PeekMsg::Tick(t))))
    }

    pub(crate) fn peek_update(&mut self, m: PeekMsg) -> Task<Msg> {
        let p = &mut self.cg.peek;
        let now = match m {
            // the buttons may notice later that the mouse has gone to a card
            PeekMsg::Over(None) if p.card.is_some() => return Task::none(),
            PeekMsg::Left(i) => {
                p.over = p.over.filter(|o| o.0 != i);
                return Task::none();
            }
            PeekMsg::Over(i) => {
                let now = Instant::now();
                p.over = i.map(|i| (i, now));
                p.card = None;
                now
            }
            PeekMsg::Card(n, Some(s)) => {
                let now = Instant::now();
                p.over = Some((button(s), now));
                p.card = Some(n);
                now
            }
            PeekMsg::Card(n, None) => {
                // the mouse may be on the next card already
                if p.card == Some(n) {
                    (p.over, p.card) = (None, None);
                }
                return Task::none();
            }
            PeekMsg::Tick(t) => t,
            PeekMsg::Shot(k, pic) => {
                p.decoding = false;
                if let Some(pic) = pic {
                    p.shot = Some((k, pic));
                }
                return Task::none();
            }
        };
        let Some((i, since)) = p.over else { return Task::none() };
        let (first, n) = frames(i);
        let k = first + (now.saturating_duration_since(since).as_secs_f32() * FPS) as usize % n;
        if p.decoding || p.shot.as_ref().is_some_and(|s| s.0 == k) {
            return Task::none();
        }
        p.decoding = true;
        Task::perform(blocking(move || decode(k)), move |pic| Msg::Peek(PeekMsg::Shot(k, pic)))
    }

    /// The buttons with the preview over them. `names`: name and one line about every button
    pub(crate) fn peek<'a>(&self, buttons: impl Into<Element<'a, Msg>>, names: Vec<(&'static str, &'static str)>) -> Element<'a, Msg> {
        Element::new(Peeking { buttons: buttons.into(), names, shots: Shots::Moving(self.cg.peek.shot.clone()), ids: None, size: PIC })
    }

    /// The same over other things: every child of `buttons` with the number of its preview, if it has one
    pub(crate) fn peek_over<'a>(&self, buttons: impl Into<Element<'a, Msg>>, all: Vec<Option<(usize, &'static str, &'static str)>>) -> Element<'a, Msg> {
        let names = all.iter().map(|a| a.map_or(("", ""), |a| (a.1, a.2))).collect();
        Element::new(Peeking { buttons: buttons.into(), names, shots: Shots::Moving(self.cg.peek.shot.clone()), ids: Some(all.iter().map(|a| a.map(|a| a.0)).collect()), size: LIGHT_PIC })
    }

    /// What the card of a switch shows: its transition in motion while the mouse is on it
    pub(crate) fn card_shot(&self, n: usize, s: Style) -> Option<Handle> {
        let (first, len) = frames(button(s));
        let moving = self.cg.peek.shot.as_ref().filter(|p| self.cg.peek.card == Some(n) && (first..first + len).contains(&p.0));
        moving.map(|p| p.1.clone()).or_else(|| STILLS.get(button(s).checked_sub(1)?)?.clone())
    }

    #[cfg(test)]
    pub(crate) fn peek_shot(&mut self, k: usize) {
        self.cg.peek.shot = decode(k).map(|p| (k, p));
    }
}

/// The same preview with a still picture for every button
pub(crate) fn stills<'a>(buttons: impl Into<Element<'a, Msg>>, names: Vec<(&'static str, &'static str)>, pics: Vec<Handle>, size: Size) -> Element<'a, Msg> {
    Element::new(Peeking { buttons: buttons.into(), names, shots: Shots::Still(pics), ids: None, size })
}

enum Shots {
    /// the frame of the transitions that is on screen now
    Moving(Option<(usize, Handle)>),
    /// a picture for every button
    Still(Vec<Handle>),
}

struct Peeking<'a> {
    buttons: Element<'a, Msg>,
    names: Vec<(&'static str, &'static str)>,
    shots: Shots,
    /// numbers of the previews when they aren't simply the places of the buttons
    ids: Option<Vec<Option<usize>>>,
    /// of a picture
    size: Size,
}

impl Peeking<'_> {
    fn id(&self, button: usize) -> Option<usize> {
        self.ids.as_ref().map_or(Some(button), |i| i.get(button).copied().flatten())
    }
}

/// Where the preview is; it moves on its own, so a quick mouse never makes it jump
#[derive(Default)]
struct State {
    over: Option<usize>,
    /// the button it was opened for last
    last: usize,
    /// middle of the top edge of that button, seen from the corner of all of them
    at: Point,
    alpha: f32,
    time: Option<Instant>,
}

impl State {
    /// One step towards the button; whether there is still a way to go
    fn step(&mut self, to: Point, now: Instant) -> bool {
        let dt = self.time.map_or(0.016, |t| now.saturating_duration_since(t).as_secs_f32()).min(0.05);
        let want = if self.over.is_some() { 1.0 } else { 0.0 };
        if self.alpha <= 0.0 {
            // a new one opens in its place
            self.at = to;
        }
        let k = 1.0 - (-dt * 16.0).exp();
        self.at = self.at + (to - self.at) * k;
        self.alpha += (want - self.alpha) * k;
        if (self.alpha - want).abs() < 0.01 {
            self.alpha = want;
        }
        let moving = self.alpha != want || (self.alpha > 0.0 && self.at.distance(to) > 0.3);
        self.time = moving.then_some(now);
        moving
    }
}

impl Widget<Msg, Theme, Renderer> for Peeking<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn size(&self) -> Size<Length> {
        self.buttons.as_widget().size()
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.buttons)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.buttons));
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.buttons.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.buttons.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.buttons.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Msg>, viewport: &Rectangle) {
        self.buttons.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        let s = tree.state.downcast_mut::<State>();
        let over = cursor.position_over(*viewport).and_then(|p| layout.children().position(|b| b.bounds().contains(p))).filter(|b| self.id(*b).is_some());
        // the gap between two buttons doesn't close the preview
        let between = over.is_none() && s.over.is_some() && cursor.is_over(layout.bounds()) && {
            let b = layout.children().nth(s.last).map(|b| b.bounds().expand(9.0));
            b.is_some_and(|b| cursor.is_over(b))
        };
        if over != s.over && !between {
            let old = std::mem::replace(&mut s.over, over);
            s.last = over.unwrap_or(s.last);
            if matches!(self.shots, Shots::Moving(_)) {
                let left = old.filter(|_| over.is_none() && self.ids.is_some()).and_then(|b| self.id(b));
                shell.publish(Msg::Peek(left.map_or(PeekMsg::Over(over.and_then(|b| self.id(b))), PeekMsg::Left)));
            }
            shell.request_redraw();
        }
        if let Event::Window(window::Event::RedrawRequested(now)) = event
            && let Some(b) = layout.children().nth(s.last)
            && (s.over.is_some() || s.alpha > 0.0)
        {
            let to = Point::ORIGIN + (Point::new(b.bounds().center_x(), b.bounds().y) - layout.position());
            if s.step(to, *now) {
                shell.request_redraw();
            }
        }
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.buttons.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, _: &Renderer, _: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Msg, Theme, Renderer>> {
        let s = tree.state.downcast_ref::<State>();
        if s.alpha <= 0.0 {
            return None;
        }
        let (pic, part) = match &self.shots {
            Shots::Moving(shot) => {
                let (k, pic) = shot.as_ref()?;
                let (first, n) = frames(self.id(s.last)?);
                let mine = (first..first + n).contains(k);
                // another one on the same page has its own picture
                if self.ids.is_some() && !mine {
                    return None;
                }
                // while the first picture of the next style is unpacked the one of the last is still there
                (pic, Some(if mine { (k - first + 1) as f32 / n as f32 } else { 0.0 }))
            }
            Shots::Still(pics) => (pics.get(s.last)?, None),
        };
        let height = layout.children().nth(s.last).map_or(0.0, |b| b.bounds().height);
        Some(overlay::Element::new(Box::new(Panel {
            at: layout.position() + translation + (s.at - Point::ORIGIN),
            height,
            alpha: s.alpha,
            name: *self.names.get(s.last)?,
            part,
            size: self.size,
            pic: pic.clone(),
        })))
    }
}

struct Panel {
    /// middle of the top edge of the button, in the window
    at: Point,
    height: f32,
    alpha: f32,
    name: (&'static str, &'static str),
    /// how far the preview has run, 0..1. None: it's a still picture
    part: Option<f32>,
    /// of the picture
    size: Size,
    pic: Handle,
}

impl Panel {
    fn words(&self) -> f32 {
        if self.part.is_some() { 54.0 } else { 46.0 }
    }
}

impl overlay::Overlay<Msg, Theme, Renderer> for Panel {
    fn layout(&mut self, _: &Renderer, window: Size) -> layout::Node {
        let b = place(self.at, self.height, self.size, self.words(), window);
        // it opens with a small move away from the button
        let slide = (1.0 - self.alpha) * 10.0;
        layout::Node::new(b.size()).move_to(Point::new(b.x, if b.y < self.at.y { b.y + slide } else { b.y - slide }))
    }

    fn draw(&self, r: &mut Renderer, _: &Theme, _: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor) {
        let (b, a) = (layout.bounds(), self.alpha);
        let everything = Rectangle::with_size(Size::INFINITE);
        r.fill_quad(
            Quad {
                bounds: b,
                border: Border { color: fade(col(LINE_HI), a), width: 1.0, radius: 14.0.into() },
                shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.55 * a), offset: Vector::new(0.0, 10.0), blur_radius: 30.0 },
                ..Quad::default()
            },
            Background::Color(fade(col(0x131318), a)),
        );
        let pic = Rectangle::new(b.position() + Vector::new(PAD, PAD), Size::new(b.width - 2.0 * PAD, b.height - 2.0 * PAD - self.words()));
        let mut image = Image::new(self.pic.clone()).opacity(a);
        image.border_radius = 8.0.into();
        r.draw_image(image, pic, pic);
        let y = pic.y + pic.height + if self.part.is_some() { 7.0 } else { -1.0 };
        for (width, color) in self.part.map(|p| [(pic.width, fade(col(LINE_HI), 0.6 * a)), (pic.width * p, ca(ACC, a))]).into_iter().flatten() {
            if width >= 1.0 {
                let bounds = Rectangle::new(Point::new(pic.x, y), Size::new(width, 2.0));
                r.fill_quad(Quad { bounds, border: Border { radius: 1.0.into(), ..Border::default() }, ..Quad::default() }, Background::Color(color));
            }
        }
        for (s, size, font, color, dy) in [(self.name.0, 14.0, UI_M, Color::WHITE, 9.0), (self.name.1, 12.0, UI, col(DIM), 29.0)] {
            let t = text::Text {
                content: s.to_string(),
                bounds: Size::new(pic.width, 18.0),
                size: Pixels(size),
                line_height: text::LineHeight::default(),
                font,
                align_x: text::Alignment::Left,
                align_y: iced::alignment::Vertical::Top,
                shaping: text::Shaping::Advanced,
                wrapping: text::Wrapping::None,
            };
            r.fill_text(t, Point::new(pic.x + 2.0, y + dy), fade(color, a), everything);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_style_has_its_frames() {
        assert_eq!(FRAMES.len(), COUNT.iter().sum::<usize>());
        assert_eq!(frames(0), (0, FRAMES.len()));
        let n = COUNT.len();
        assert_eq!(frames(n), (FRAMES.len() - COUNT[n - 1], COUNT[n - 1]));
        let size = |h: Handle| if let Handle::Rgba { width, height, .. } = h { (width, height) } else { (0, 0) };
        for i in 1..=n {
            assert_eq!(size(decode(frames(i).0).unwrap()), (PIC.width as u32, PIC.height as u32));
        }
        assert!(decode(FRAMES.len() + LIGHT_FRAMES.len()).is_none());
    }

    #[test]
    fn the_light_has_its_frames() {
        assert_eq!(LIGHT_FRAMES.len(), LIGHT_COUNT.iter().sum::<usize>());
        for i in [REAL_LIGHT, AFTER_RAIN] {
            let (from, n) = frames(i);
            for k in [from, from + n - 1] {
                let Some(Handle::Rgba { width, height, .. }) = decode(k) else { panic!("{i}: no frame {k}") };
                assert_eq!((width, height), (LIGHT_PIC.width as u32, LIGHT_PIC.height as u32));
            }
        }
        assert!(decode(frames(AFTER_RAIN).0 + LIGHT_COUNT[1]).is_none());
    }

    /// The card of the new light plays its preview and brings the switch of the rain, which has its own.
    /// CLIPFORGE_LOOK=<folder> also saves pictures
    #[test]
    fn the_light_shows_itself_before_it_is_picked() {
        use crate::studio::{CMsg, FxFlag};
        use iced::advanced::renderer::{Headless, Style as Ink};
        use iced_runtime::user_interface::{Cache, UserInterface};
        let out = std::env::var("CLIPFORGE_LOOK").ok();
        if out.is_some() {
            clipforge_core::i18n::set(clipforge_core::i18n::Lang::Ru);
        }
        let mut app = App::new().0;
        app.clip = Default::default();
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let (w, h) = (1200u32, 900u32);
        let size = Size::new(w as f32, h as f32);
        for (light, want, name) in [(false, REAL_LIGHT, "light"), (true, AFTER_RAIN, "rain")] {
            app.clip.fx.light = light;
            let _ = app.effects_step();
            app.now += Duration::from_secs(3);
            app.cg.peek.shot = None;
            let mut ui = UserInterface::build(app.effects_step(), size, Cache::new(), &mut r);
            let (mut over, mut left, mut pick, mut rain) = (None, false, false, false);
            for y in (6..h).step_by(12) {
                for x in (6..w).step_by(24) {
                    let at = Point::new(x as f32, y as f32);
                    let mut got = Vec::new();
                    for e in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
                        ui.update(&[Event::Mouse(e)], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut got);
                    }
                    for m in got {
                        match m {
                            Msg::Peek(PeekMsg::Over(Some(i))) if i == want => drop(over.get_or_insert(at)),
                            Msg::Peek(PeekMsg::Left(i)) if i == want => left = true,
                            Msg::Clip(CMsg::Gfx("light")) => pick = true,
                            Msg::Clip(CMsg::Fx(FxFlag::Rain, _)) => rain = true,
                            _ => {}
                        }
                    }
                }
            }
            drop(ui);
            let at = over.unwrap_or_else(|| panic!("{name}: no preview"));
            assert!(left && pick && rain == light, "{name}: left {left}, pick {pick}, rain {rain}");
            app.peek_shot(frames(want).0 + 40);
            let mut ui = UserInterface::build(app.effects_step(), size, Cache::new(), &mut r);
            let mut now = Instant::now();
            for _ in 0..60 {
                now += Duration::from_millis(16);
                let ev = [Event::Mouse(mouse::Event::CursorMoved { position: at }), Event::Window(window::Event::RedrawRequested(now))];
                ui.update(&ev, mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut Vec::new());
            }
            ui.draw(&mut r, &Theme::Dark, &Ink { text_color: col(crate::TEXT) }, mouse::Cursor::Available(at));
            let px = r.screenshot(iced::Size::new(w, h), 1.0, col(crate::BG));
            if let Some(o) = &out {
                image::RgbaImage::from_raw(w, h, px).unwrap().save(format!("{o}/gfx_{name}.png")).unwrap();
            }
        }
    }

    #[test]
    fn preview_is_always_whole_in_the_window() {
        let words = 46.0;
        for window in [Size::new(1440.0, 900.0), Size::new(1920.0, 1040.0), Size::new(1100.0, 700.0), Size::new(900.0, 600.0)] {
            for size in [Size::new(720.0, 405.0), PIC] {
                for height in [36.0, 264.0] {
                    // the page is scrolled: a part of the button may be out of the window
                    for y in (-200..window.height as i32 + 100).step_by(7) {
                        for x in [40.0, 450.0, window.width - 40.0] {
                            let at = Point::new(x, y as f32);
                            let b = place(at, height, size, words, window);
                            let all = Rectangle::with_size(window);
                            assert!(b.is_within(&all), "{window:?} {at:?}: {b:?}");
                            let pic = Size::new(b.width - 2.0 * PAD, b.height - 2.0 * PAD - words);
                            assert!((pic.width / pic.height - size.width / size.height).abs() < 0.02, "{pic:?}");
                            assert!(pic.width <= size.width && pic.width >= size.width * 0.44, "{pic:?}");
                        }
                    }
                }
            }
        }
        // the cards of the HUD in the middle of the window: the picture is smaller, but doesn't cover them
        let b = place(Point::new(450.0, 349.0), 264.0, Size::new(720.0, 405.0), words, Size::new(1440.0, 898.0));
        assert!(b.y + b.height <= 349.0 && b.width > 450.0, "{b:?}");
    }

    #[test]
    fn preview_opens_glides_and_closes() {
        let (mut s, mut now) = (State::default(), Instant::now());
        let mut run = |s: &mut State, to: Point| {
            let mut n = 0;
            while s.step(to, now) {
                now += Duration::from_millis(16);
                n += 1;
                assert!(n < 100);
            }
            n
        };
        s.over = Some(1);
        run(&mut s, Point::new(100.0, 0.0));
        assert!(s.alpha == 1.0 && s.at.x == 100.0);
        assert!(run(&mut s, Point::new(300.0, 0.0)) > 5 && (s.at.x - 300.0).abs() < 0.4);
        s.over = None;
        run(&mut s, Point::new(300.0, 0.0));
        assert_eq!(s.alpha, 0.0);
    }
}
