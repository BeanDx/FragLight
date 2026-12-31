// Game HUD in the recording: a card with a real picture for every HUD, a bigger one over the card under the
// mouse, and the name of the player in the video.
use crate::studio::{CMsg, FxFlag};
use crate::{ACC, App, DIM, H, LINE_HI, Msg, TEXT, UI_M, ca, col, mix, white};
use clipforge_core::i18n::tr;
use iced::widget::{column, container, image, text};
use iced::{Background, Border, Color, ContentFit, Element, Length, Shadow, Size, Vector};
use std::sync::LazyLock;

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

impl App {
    pub(crate) fn hud_cards(&self) -> Element<'_, Msg> {
        let cards: Vec<Element<Msg>> = MODES.iter().zip(SMALL.iter()).enumerate().map(|(i, ((id, name, short, _), pic))| {
            let on = self.clip.fx.hud == *id;
            let hid = H::St(HV_HUD + i as u32);
            let h = self.hv(hid);
            let sl = self.sel(hid, on);
            let pic = image(pic.clone()).content_fit(ContentFit::Cover).width(Length::Fill).height(Length::Fill).border_radius(crate::round_top(11.0)).opacity(0.8 + 0.2 * h.max(sl));
            let words = column![
                text(tr(name)).font(UI_M).size(14.5).color(mix(mix(col(TEXT), Color::WHITE, h), Color::WHITE, sl)),
                text(tr(short)).size(12).color(col(DIM)),
            ]
            .spacing(3);
            // the picture ends where the border starts
            let b = container(column![crate::aspect::aspect(pic, 1.25), container(words).padding([10, 12])]).padding(1).width(Length::Fill).style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02 + 0.03 * h), ca(ACC, 0.1), sl))),
                border: Border { color: mix(mix(col(LINE_HI), col(0x55555f), h), ca(ACC, 0.8), sl), width: 1.0, radius: 12.0.into() },
                shadow: crate::sh(Shadow { color: mix(Color::TRANSPARENT, ca(0x7c6cff, 0.3), sl), offset: Vector::ZERO, blur_radius: 16.0 }),
                ..Default::default()
            });
            crate::bodycam_view::hoverable(b, hid, Msg::Clip(CMsg::Hud(id)))
        })
        .collect();
        let names = MODES.iter().map(|m| (tr(m.1), tr(m.2))).collect();
        crate::style_peek::stills(crate::equal::equal(cards, 10.0), names, PICS.clone(), BIG)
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
            let _ = app.video_step();
            app.now += Duration::from_secs(1);
            let page = match page { 0 => app.effects_step(), 1 => app.video_step(), _ => app.render_step() };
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
    }
}
