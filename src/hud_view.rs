// Game HUD in the recording: a card with a real picture for every HUD, a bigger one over the card under the
// mouse, and the name of the player in the video.
use crate::studio::{CMsg, FxFlag};
use crate::anim::{self, Tween};
use crate::{ACC, App, DIM, H, LINE_HI, Msg, TEAL, TEXT, UI_M, ca, col, mix, white};
use clipforge_core::i18n::tr;
use iced::advanced::widget::{self, Operation, operation};
use iced::widget::{column, container, image, text};
use iced::{Background, Border, Color, ContentFit, Element, Length, Rectangle, Shadow, Size, Task, Vector};
use std::sync::LazyLock;
use std::time::Instant;

const HV_HUD: u32 = 80; // +i
/// id, name, what it is in a few words, explanation
const MODES: [(&str, &str, &str, &str); 4] = [
    ("game", "As in game", "through the player's eyes: radar, health, ammo", "The real CS2 HUD from the player's eyes: health, armor, ammo, money, radar, scoreboard. Done by an HLAE hook with mirv_pov."),
    ("match", "FragLight HUD", "only what matters, in a clean look", "A HUD like a player's in a match, with values from the demo: money, health, armor, ammo, the scoreboard with score and round time."),
    ("full", "As in demo", "the spectator panel with the player's name", "The spectator HUD as is: player panel at the bottom, money, weapons, killfeed."),
    ("killfeed", "Killfeed only", "a clean shot for editing", "Hides the whole HUD except the killfeed in the top right. A clean shot for editing."),
];
/// The same second of the same demo in every HUD
static PICS: LazyLock<Vec<image::Handle>> = LazyLock::new(|| {
    pics([include_bytes!("../assets/hud_game.jpg"), include_bytes!("../assets/hud_match.jpg"), include_bytes!("../assets/hud_full.jpg"), include_bytes!("../assets/hud_killfeed.jpg")])
});
/// The same for the cards: the part of the frame where the HUD is, or it's too small to see
static SMALL: LazyLock<Vec<image::Handle>> = LazyLock::new(|| {
    pics([
        include_bytes!("../assets/hud_game_small.jpg"),
        include_bytes!("../assets/hud_match_small.jpg"),
        include_bytes!("../assets/hud_full_small.jpg"),
        include_bytes!("../assets/hud_killfeed_small.jpg"),
    ])
});

fn pics(files: [&'static [u8]; 4]) -> Vec<image::Handle> {
    files.into_iter().map(image::Handle::from_bytes).collect()
}

const BIG: Size = Size::new(720.0, 405.0);

/// the block with the cards, and the bar of the steps over the page
pub(crate) const HUD_ID: &str = "hud-block";
pub(crate) const BAR_ID: &str = "steps-bar";
/// seconds: the way to the cards, one blink of the right card, and how many times it blinks
const WAY: f32 = 0.55;
const BLINK: f32 = 0.8;
const BLINKS: f32 = 3.0;

/// Where the cards of the HUD are on the page
#[derive(Debug, Clone, Default)]
pub struct Place {
    origin: f32,
    max: f32,
    hud: Option<f32>,
    bar: f32,
}

impl Operation<Place> for Place {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Place>)) {
        operate(self);
    }
    fn scrollable(&mut self, id: Option<&widget::Id>, bounds: Rectangle, content: Rectangle, _: Vector, _: &mut dyn operation::Scrollable) {
        if id == Some(&widget::Id::new(crate::SCROLL_ID)) {
            (self.origin, self.max) = (content.y, (content.height - bounds.height).max(0.0));
        }
    }
    fn container(&mut self, id: Option<&widget::Id>, bounds: Rectangle) {
        if id == Some(&widget::Id::new(HUD_ID)) {
            self.hud = Some(bounds.y);
        } else if id == Some(&widget::Id::new(BAR_ID)) {
            self.bar = bounds.height;
        }
    }
    fn finish(&self) -> operation::Outcome<Place> {
        operation::Outcome::Some(self.clone())
    }
}

pub(crate) fn find() -> Task<Msg> {
    widget::operate(Place::default()).map(|p| Msg::Clip(CMsg::HudPlace(p)))
}

/// Scrolls the page to the cards of the HUD, and the card of the game blinks for a moment
#[derive(Default)]
pub(crate) struct Jump {
    scroll: Option<Tween>,
    at: Option<Instant>,
}

impl Jump {
    pub(crate) fn start(&mut self, p: Place, now: Instant) {
        let Some(hud) = p.hud else { return };
        let mut tw = Tween::new(0.0, WAY, anim::INK);
        // right under the bar of the steps
        tw.go((hud - p.origin - crate::stick::TOP - p.bar - crate::stick::GAP).clamp(0.0, p.max), now);
        *self = Jump { scroll: Some(tw), at: Some(now) };
    }
    pub(crate) fn busy(&self, now: Instant) -> bool {
        self.scroll.is_some() || self.at.is_some_and(|at| anim::secs(at, now) < WAY + BLINK * BLINKS + 0.1)
    }
    pub(crate) fn moving(&self) -> bool {
        self.scroll.is_some()
    }
    /// The user scrolls on their own; the card still blinks
    pub(crate) fn stop(&mut self) {
        self.scroll = None;
    }
    pub(crate) fn glow(&self, now: Instant) -> f32 {
        let Some(at) = self.at else { return 0.0 };
        let t = (anim::secs(at, now) - WAY * 0.8) / BLINK;
        if (0.0..BLINKS).contains(&t) { (t * std::f32::consts::PI).sin().powi(2) } else { 0.0 }
    }
}

impl App {
    /// A step of the way to the cards, every frame while it lasts
    pub(crate) fn hud_jump_frame(&mut self) -> Task<Msg> {
        let Some(tw) = self.hud_jump.scroll else { return Task::none() };
        if !tw.busy(self.now) {
            self.hud_jump.scroll = None;
        }
        if self.tab != crate::tab::DEMO || self.wz_step() != 2 {
            self.hud_jump = Jump::default();
            return Task::none();
        }
        iced::widget::operation::scroll_to(crate::SCROLL_ID, iced::widget::scrollable::AbsoluteOffset { x: None, y: Some(tw.value(self.now)) })
    }

    pub(crate) fn hud_cards(&self) -> Element<'_, Msg> {
        let cards: Vec<Element<Msg>> = MODES.iter().zip(SMALL.iter()).enumerate().map(|(i, ((id, name, short, _), pic))| {
            let on = self.clip.fx.hud == *id;
            let hid = H::St(HV_HUD + i as u32);
            let g = if *id == "game" { self.hud_jump.glow(self.now) } else { 0.0 };
            self.pic_card(hid, pic.clone(), 1.25, tr(name), tr(short), on, g, Msg::Clip(CMsg::Hud(id)))
        })
        .collect();
        let names = MODES.iter().map(|m| (tr(m.1), tr(m.2))).collect();
        crate::style_peek::stills(crate::equal::equal(cards, 10.0), names, PICS.clone(), BIG)
    }

    /// A choice with a picture over its name. `g` 0..1: it glows to be noticed
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pic_card<'a>(&self, hid: H, pic: image::Handle, ratio: f32, name: &'a str, short: &'a str, on: bool, g: f32, msg: Msg) -> Element<'a, Msg> {
        let h = self.hv(hid);
        let sl = self.sel(hid, on);
        let pic = image(pic).content_fit(ContentFit::Cover).width(Length::Fill).height(Length::Fill).border_radius(crate::round_top(11.0)).opacity(0.8 + 0.2 * h.max(sl).max(g));
        let words = column![
            text(name).font(UI_M).size(14.5).color(mix(mix(col(TEXT), Color::WHITE, h), Color::WHITE, sl)),
            text(short).size(12).color(col(DIM)),
        ]
        .spacing(3);
        // the picture ends where the border starts
        let b = container(column![crate::aspect::aspect(pic, ratio), container(words).padding([10, 12])]).padding(1).width(Length::Fill).style(move |_| container::Style {
            background: Some(Background::Color(mix(mix(white(0.02 + 0.03 * h), ca(ACC, 0.1), sl), ca(TEAL, 0.12), g))),
            border: Border { color: mix(mix(mix(col(LINE_HI), col(0x55555f), h), ca(ACC, 0.8), sl), col(TEAL), g), width: 1.0 + g, radius: 12.0.into() },
            shadow: crate::sh(Shadow { color: mix(mix(Color::TRANSPARENT, ca(0x7c6cff, 0.3), sl), ca(TEAL, 0.55), g), offset: Vector::ZERO, blur_radius: 16.0 + 10.0 * g }),
            ..Default::default()
        });
        crate::bodycam_view::hoverable(b, hid, msg)
    }

    pub(crate) fn hud_help(&self) -> &'static str {
        MODES.iter().find(|m| m.0 == self.clip.fx.hud).map_or("", |m| tr(m.3))
    }

    /// The switch says what it does with what is picked right now
    pub(crate) fn nick_switch(&self) -> Element<'_, Msg> {
        let fx = &self.clip.fx;
        let hint = if fx.hud_has_name() {
            t!("Shows in the video whose moment it is. Not needed now: this HUD already has the name")
        } else if self.demo.players_picked() < 2 {
            t!("Shows in the video whose moment it is. Works when there are moments of several players, yours has one now")
        } else if fx.hud_mode() == "match" {
            t!("Shows in the video whose moment it is: avatar and name at the bottom, the whole moment")
        } else if fx.hud_mode() == "killfeed" {
            t!("Shows in the video whose moment it is: avatar and name at the bottom for 3 seconds. Once if moments of one player go in a row")
        } else {
            t!("Shows in the video whose moment it is: avatar and name under the score for 3 seconds. Once if moments of one player go in a row")
        };
        self.fx_switch(FxFlag::Nick, t!("Player's name"), hint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::renderer::{Headless, Style};
    use iced::{Event, Point, mouse, window};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use std::time::Duration;

    /// Every card picks its HUD and opens a bigger picture over itself, and the name has its switch.
    /// CLIPFORGE_PAGE=<png> also saves pictures of the page: as it is, and with the mouse on every card
    #[test]
    fn a_hud_is_picked_by_its_picture() {
        let mut app = App::new().0;
        app.clip = Default::default();
        app.now = app.shown + Duration::from_secs(3);
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let (w, h) = (1200u32, 1700u32);
        let size = Size::new(w as f32, h as f32);
        let mut picks = std::collections::BTreeMap::new();
        let mut nick = false;
        let mut ui = UserInterface::build(app.effects_step(), size, Cache::new(), &mut r);
        for y in (6..h).step_by(20) {
            for x in (6..w).step_by(24) {
                let at = Point::new(x as f32, y as f32);
                let mut out = Vec::new();
                for e in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
                    ui.update(&[Event::Mouse(e)], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut out);
                }
                for m in out {
                    match m {
                        Msg::Clip(CMsg::Hud(id)) => drop(picks.entry(id).or_insert(at)),
                        Msg::Clip(CMsg::Fx(FxFlag::Nick, false)) => nick = true,
                        _ => {}
                    }
                }
            }
        }
        drop(ui);
        let out = std::env::var("CLIPFORGE_PAGE").ok();
        if std::env::var("CLIPFORGE_LANG").is_ok_and(|l| l == "ru") {
            clipforge_core::i18n::set(clipforge_core::i18n::Lang::Ru);
        }
        let mut shot = |app: &App, at: Point, name: &str| {
            let mut ui = UserInterface::build(app.effects_step(), size, Cache::new(), &mut r);
            let mut now = std::time::Instant::now();
            for _ in 0..60 {
                now += Duration::from_millis(16);
                let ev = [Event::Mouse(mouse::Event::CursorMoved { position: at }), Event::Window(window::Event::RedrawRequested(now))];
                ui.update(&ev, mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut Vec::new());
            }
            ui.draw(&mut r, &iced::Theme::Dark, &Style { text_color: col(TEXT) }, mouse::Cursor::Available(at));
            let px = r.screenshot(iced::Size::new(w, h), 1.0, col(crate::BG));
            if let Some(o) = &out {
                ::image::RgbaImage::from_raw(w, h, px.clone()).unwrap().save(o.replace(".png", &format!("_{name}.png"))).unwrap();
            }
            px
        };
        let still = shot(&app, Point::ORIGIN, "page");
        assert_eq!(picks.keys().copied().collect::<Vec<_>>(), ["full", "game", "killfeed", "match"]);
        assert!(nick, "the switch of the name");
        for (id, at) in &picks {
            let over = shot(&app, *at, id);
            // far above the card, where nothing else changes under the mouse
            let row = ((at.y as usize - 120) * w as usize) * 4;
            assert!(still[row..row + w as usize * 4] != over[row..row + w as usize * 4], "{id}: no preview");
        }
        app.clip.fx.hud = "game".into();
        assert!(app.hud_help().contains("CS2"));
    }

    /// The plates of whoever is talking can be switched only with the HUD that has them, otherwise a button leads to the HUDs
    #[test]
    fn plates_need_the_hud_of_the_game() {
        let mut app = App::new().0;
        app.clip = Default::default();
        app.clip.voice = "team".into();
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let size = Size::new(1200.0, 1400.0);
        let mut clicks = |app: &mut App| {
            let _ = app.sound_step();
            app.now += Duration::from_secs(1);
            let mut ui = UserInterface::build(app.sound_step(), size, Cache::new(), &mut r);
            let (mut plates, mut hud) = (false, false);
            for y in (6..1400).step_by(12) {
                for x in (6..1200).step_by(24) {
                    let at = Point::new(x as f32, y as f32);
                    let mut out = Vec::new();
                    for e in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
                        ui.update(&[Event::Mouse(e)], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut out);
                    }
                    plates |= out.iter().any(|m| matches!(m, Msg::Clip(CMsg::Fx(FxFlag::VoiceHud, false))));
                    hud |= out.iter().any(|m| matches!(m, Msg::Clip(CMsg::FindHud)));
                }
            }
            (plates, hud)
        };
        assert_eq!(clicks(&mut app), (false, true));
        app.clip.fx.hud = "game".into();
        assert_eq!(clicks(&mut app), (true, false));
        app.clip.voice = "none".into();
        assert_eq!(clicks(&mut app), (false, false));
    }

    /// The button of the Sound step brings the cards under the bar of the steps, which stays on the screen and takes the
    /// mouse from what is behind it. CLIPFORGE_LOOK=<folder> also saves pictures of the way
    #[test]
    fn the_way_to_the_hud() {
        let out = std::env::var("CLIPFORGE_LOOK").ok();
        let mut app = App::new().0;
        // settings of a new folder may open the setup wizard over the page
        app.setup = Default::default();
        if out.is_some() {
            clipforge_core::i18n::set(clipforge_core::i18n::Lang::Ru);
        }
        app.clip = Default::default();
        app.tab = crate::tab::DEMO;
        app.demo = crate::demo_view::with_moments();
        app.demo.step = 2;
        app.now = app.shown + Duration::from_secs(3);
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(crate::UI, 14.0.into(), Some(if out.is_some() { "wgpu" } else { "tiny-skia" }))).unwrap();
        let size = Size::new(1440.0, 898.0);
        let mut ui = UserInterface::build(app.view(), size, Cache::new(), &mut r);
        let mut place = Place::default();
        ui.operate(&r, &mut operation::black_box(&mut place));
        let mut cache = ui.into_cache();
        assert!(place.hud.is_some() && place.bar > 40.0 && place.max > 300.0, "{place:?}");
        let start = app.now;
        app.hud_jump.start(place.clone(), start);
        let (mut still, mut lit) = (0.0, 0.0f32);
        for (i, ms) in [0u64, 250, 840, 1300, 4000].into_iter().enumerate() {
            app.now = start + Duration::from_millis(ms);
            let y = app.hud_jump.scroll.map_or(still, |t| t.value(app.now));
            drop(app.hud_jump_frame());
            still = y;
            lit = lit.max(app.hud_jump.glow(app.now));
            let mut ui = UserInterface::build(app.view(), size, cache, &mut r);
            ui.operate(&r, &mut operation::scrollable::scroll_to::<()>(widget::Id::new(crate::SCROLL_ID), iced::widget::scrollable::AbsoluteOffset { x: None, y: Some(y) }));
            let at = Point::new(1000.0, if y > 0.0 { crate::stick::TOP } else { 48.0 } + place.bar / 2.0 - 4.0);
            let mut msgs = Vec::new();
            for e in [Event::Window(window::Event::RedrawRequested(Instant::now())), Event::Mouse(mouse::Event::CursorMoved { position: at }), Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))] {
                ui.update(&[e], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut msgs);
            }
            let clicks: Vec<_> = msgs.iter().filter(|m| matches!(m, Msg::Clip(_))).collect();
            assert!(matches!(clicks[..], [Msg::Clip(CMsg::Step(_))]), "{ms} ms: {clicks:?}");
            if let Some(o) = &out {
                let mut px = Vec::new();
                for _ in 0..4 {
                    ui.draw(&mut r, &iced::Theme::Dark, &Style { text_color: col(TEXT) }, mouse::Cursor::Unavailable);
                    px = r.screenshot(iced::Size::new(1440, 898), 1.0, col(crate::BG));
                    std::thread::sleep(Duration::from_millis(150));
                }
                ::image::RgbaImage::from_raw(1440, 898, px).unwrap().save(format!("{o}/way_{i}.png")).unwrap();
            }
            cache = ui.into_cache();
            // a page behind the dark strip over the bar isn't pressed, and the wheel takes the page over
            let mut ui = UserInterface::build(app.view(), size, cache, &mut r);
            let (gap, mut msgs) = (Point::new(1000.0, crate::stick::TOP - 6.0), Vec::new());
            for e in [mouse::Event::CursorMoved { position: gap }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0.0, y: 0.0 } }] {
                ui.update(&[Event::Mouse(e)], mouse::Cursor::Available(gap), &mut r, &mut iced::advanced::clipboard::Null, &mut msgs);
            }
            let clip: Vec<_> = msgs.iter().filter(|m| matches!(m, Msg::Clip(_) | Msg::Hover(_, true))).collect();
            assert_eq!(clip.len(), app.hud_jump.moving() as usize, "{ms} ms: {clip:?}");
            cache = ui.into_cache();
        }
        assert!(app.hud_jump.scroll.is_none() && !app.hud_jump.busy(app.now));
        assert!(still > 300.0 && lit > 0.5, "{still} {lit}");
    }

    /// CLIPFORGE_LOOK=<folder>: the pages of the video and the effects in a window of the usual size, drawn by the graphics
    /// card as in the app, with the mouse on a card of a HUD
    #[test]
    fn pages_to_look_at() {
        let Ok(out) = std::env::var("CLIPFORGE_LOOK") else { return };
        let mut app = App::new().0;
        clipforge_core::i18n::set(clipforge_core::i18n::Lang::Ru);
        app.clip = Default::default();
        app.now = app.shown + Duration::from_secs(3);
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(crate::UI, 14.0.into(), Some("wgpu"))).unwrap();
        let (w, h) = (1440u32, 898u32);
        let mut shot = |app: &mut App, name: &str, page: u8, scroll: f32, at: Point| {
            // the colors flow over to what is chosen
            let _ = (app.video_step(), app.sound_step());
            app.now += Duration::from_secs(1);
            let page = match page { 0 => app.effects_step(), 1 => app.video_step(), 2 => app.render_step(), _ => app.sound_step() };
            let page = container(iced::widget::scrollable(container(page).padding([20, 0])).height(Length::Fill)).padding(iced::Padding { left: 290.0, right: 40.0, ..Default::default() });
            let mut ui = UserInterface::build(page, Size::new(w as f32, h as f32), Cache::new(), &mut r);
            let mut now = std::time::Instant::now();
            let mut send = |ui: &mut UserInterface<'_, Msg, iced::Theme, iced::Renderer>, r: &mut iced::Renderer, e: Event| {
                ui.update(&[e], mouse::Cursor::Available(at), r, &mut iced::advanced::clipboard::Null, &mut Vec::new());
            };
            send(&mut ui, &mut r, Event::Mouse(mouse::Event::CursorMoved { position: at }));
            send(&mut ui, &mut r, Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -scroll } }));
            for _ in 0..60 {
                now += Duration::from_millis(16);
                send(&mut ui, &mut r, Event::Mouse(mouse::Event::CursorMoved { position: at }));
                send(&mut ui, &mut r, Event::Window(window::Event::RedrawRequested(now)));
            }
            let mut px = Vec::new();
            // the pictures are unpacked in the background after they are drawn for the first time
            for _ in 0..4 {
                ui.draw(&mut r, &iced::Theme::Dark, &Style { text_color: col(TEXT) }, mouse::Cursor::Available(at));
                px = r.screenshot(iced::Size::new(w, h), 1.0, col(crate::BG));
                std::thread::sleep(Duration::from_millis(250));
            }
            ::image::RgbaImage::from_raw(w, h, px).unwrap().save(format!("{out}/{name}.png")).unwrap();
        };
        shot(&mut app, "hud_middle", 0, 660.0, Point::new(700.0, 480.0));
        shot(&mut app, "hud_low", 0, 330.0, Point::new(420.0, 760.0));
        shot(&mut app, "video", 1, 0.0, Point::ORIGIN);
        (app.clip.blur_len, app.clip.blur_samples) = (2.5, 6);
        shot(&mut app, "video_strong", 1, 0.0, Point::ORIGIN);
        app.clip.blur_short = true;
        shot(&mut app, "video_short", 1, 0.0, Point::ORIGIN);
        app.demo = crate::demo_view::with_moments();
        shot(&mut app, "render", 2, 0.0, Point::ORIGIN);
        app.clip.phone = true;
        shot(&mut app, "render_phone", 2, 0.0, Point::ORIGIN);
        app.clip.voice = "team".into();
        shot(&mut app, "voices_full", 3, 2000.0, Point::ORIGIN);
        app.clip.fx.hud = "game".into();
        shot(&mut app, "voices_game", 3, 2000.0, Point::ORIGIN);
    }
}
