// Under the cards of the graphics, for Max quality: what this PC needs for it. The game window is twice the video, so
// the driver has to offer a screen bigger than the real one, and every graphics card has its own place to turn that on.
use crate::studio::CMsg;
use crate::{ACC, App, DIM, H, LINE_HI, MONO_B, Msg, WARN, TEAL, TEXT, UI_M, blocking, ca, col, mix};
use clipforge_core::i18n::tr;
use clipforge_core::rec::display::{UltraCheck, ultra_check};
use iced::widget::{column, container, row, text};
use iced::{Background, Border, Color, Element, Length, Task};

const HV_AGAIN: u32 = 111;
const AMD: [&str; 4] = ["Open AMD Software: Adrenalin Edition", "Click the gear at the top right", "Open the Display tab", "Turn on Virtual Super Resolution"];
const NVIDIA: [&str; 4] = ["Open NVIDIA Control Panel", "Manage 3D settings → Global Settings", "DSR - Factors: tick 4.00x", "Click Apply"];

#[derive(Default)]
pub(crate) struct Ultra {
    check: Option<UltraCheck>,
    busy: bool,
    /// the newest question, an older answer doesn't count
    req: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum St {
    Ok,
    Bad,
    Info,
}

fn line<'a>(st: St, head: String, body: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
    let (sign, c) = match st {
        St::Ok => ("✓", col(TEAL)),
        St::Bad => ("!", col(WARN)),
        St::Info => ("i", col(DIM)),
    };
    let dot = container(text(sign).font(MONO_B).size(11).color(c)).center_x(20).center_y(20).style(move |_| container::Style {
        background: Some(Background::Color(Color { a: 0.1, ..c })),
        border: Border { color: Color { a: 0.5, ..c }, width: 1.0, radius: 10.0.into() },
        ..Default::default()
    });
    row![dot, column![text(head).font(UI_M).size(13.5).color(col(TEXT)), body.into()].spacing(4).width(Length::Fill)].spacing(12).into()
}

fn dim<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Msg> {
    text(s).size(12.5).color(col(DIM)).into()
}

impl App {
    /// The game window of Max quality and the video that comes out of it
    fn ultra_sizes(&self) -> ((u32, u32), (u32, u32)) {
        let c = &self.clip;
        let r = c.res();
        let wide = if c.stretch && c.aspect == "4:3" { (r.4 as f64 * 16.0 / 18.0).round() as u32 * 2 } else { r.3 };
        ((r.3 * 2, r.4 * 2), (wide, r.4))
    }

    /// Looks at the screen modes again, only when Max quality is chosen
    pub(crate) fn ultra_ask(&mut self) -> Task<Msg> {
        if !(self.clip.fx.rtx && self.clip.fx.ultra) {
            return Task::none();
        }
        let ((w, h), _) = self.ultra_sizes();
        self.ultra.busy = true;
        self.ultra.req += 1;
        let req = self.ultra.req;
        Task::perform(blocking(move || ultra_check(w, h)), move |c| Msg::Clip(CMsg::UltraGot(req, c)))
    }

    pub(crate) fn ultra_got(&mut self, req: u32, c: UltraCheck) {
        if req == self.ultra.req {
            (self.ultra.check, self.ultra.busy) = (Some(c), false);
        }
    }

    pub(crate) fn ultra_panel(&self) -> Element<'_, Msg> {
        let ((rw, rh), (ow, oh)) = self.ultra_sizes();
        let check = self.ultra.check.as_ref();
        let how = check.and_then(|c| match c.vendor {
            "amd" => Some(("AMD Virtual Super Resolution (VSR)", AMD)),
            "nvidia" => Some(("NVIDIA DSR", NVIDIA)),
            _ => None,
        });
        let card = match check {
            Some(UltraCheck { gpu: Some(g), .. }) => line(St::Ok, t!("Graphics card").into(), dim(g.clone())),
            Some(_) => line(St::Info, t!("Graphics card").into(), dim(t!("couldn't tell which one"))),
            None => line(St::Info, t!("Graphics card").into(), dim(t!("checking..."))),
        };
        let mut head = t!("A screen bigger than the real one").to_string();
        if let Some((name, _)) = how {
            head = format!("{head} · {name}");
        }
        let again = || self.chip_btn(H::St(HV_AGAIN), if self.ultra.busy { t!("checking...") } else { t!("Check again") }, Msg::Clip(CMsg::UltraAsk));
        let screen = match check {
            None => line(St::Info, head, dim(t!("checking..."))),
            Some(c) => {
                let (sw, sh) = c.screen.unwrap_or_default();
                if c.fits_now {
                    line(St::Ok, head, dim(t!("The screen is {w}x{h}, big enough already: nothing to turn on.", w = sw, h = sh)))
                } else if let Some((mw, mh)) = c.mode {
                    line(St::Ok, head, dim(t!("It's on. While recording the screen becomes {mw}x{mh}, then goes back to {w}x{h}.", mw, mh, w = sw, h = sh)))
                } else if let Some((bw, bh)) = c.biggest {
                    // turned on, but this video is too big for it
                    let s = t!("It's on, but the biggest mode is {bw}x{bh}, and the game window of {w}x{h} with its frame doesn't fit. Choose a smaller resolution in the Video step, otherwise the game is recorded at the normal one.", bw, bh, w = rw, h = rh);
                    line(St::Bad, head, column![text(s).size(12.5).color(col(TEXT)), again()].spacing(10))
                } else if let Some((_, steps)) = how {
                    let list = column(steps.iter().enumerate().map(|(i, s)| {
                        let n = container(text((i + 1).to_string()).font(MONO_B).size(11).color(col(ACC))).center_x(20).center_y(20).style(|_| container::Style {
                            background: Some(Background::Color(ca(ACC, 0.1))),
                            border: Border { color: mix(col(LINE_HI), col(ACC), 0.5), width: 1.0, radius: 6.0.into() },
                            ..Default::default()
                        });
                        row![n, text(tr(s)).size(13).color(col(TEXT))].spacing(10).align_y(iced::Alignment::Center).into()
                    }))
                    .spacing(6);
                    let why = text(t!("It's off. Without it the game is recorded at the normal resolution, and there's no double quality. Turn it on once:")).size(12.5).color(col(TEXT));
                    line(St::Bad, head, column![why, list, again()].spacing(10))
                } else {
                    line(St::Bad, head, dim(t!("This graphics card has no modes bigger than the screen. Max quality still removes the grain and the haze, but the recording is at the normal resolution.")))
                }
            }
        };
        let rec = t!("The game is recorded at {rw}x{rh}, the video comes out at {ow}x{oh}. Everything on the screen gets smaller meanwhile and may be slow: that's normal, it goes back afterwards.", rw, rh, ow, oh);
        column![
            card,
            screen,
            line(St::Info, t!("While recording").into(), dim(rec)),
            line(St::Info, t!("Time and space").into(), dim(t!("The render takes about 3-4 times longer: every frame is 4 times bigger. The raw recordings take more space on the disk too."))),
        ]
        .spacing(14)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::renderer::{Headless, Style};
    use iced::{Event, Point, Size, mouse, window};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use std::time::{Duration, Instant};

    /// The button to check again is there only when something has to be turned on or changed.
    /// CLIPFORGE_LOOK=<folder> also saves pictures
    #[test]
    fn says_what_to_turn_on() {
        let out = std::env::var("CLIPFORGE_LOOK").ok();
        let mut app = App::new().0;
        if out.is_some() {
            clipforge_core::i18n::set(clipforge_core::i18n::Lang::Ru);
        }
        app.clip = Default::default();
        (app.clip.fx.rtx, app.clip.fx.ultra) = (true, true);
        for f in crate::FONTS {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(std::borrow::Cow::Borrowed(f));
        }
        let mut r = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let (w, h) = (1100u32, 430u32);
        let c = |vendor, gpu: &str, mode, biggest, fits_now| UltraCheck { screen: Some((1920, 1080)), mode, biggest, fits_now, vendor, gpu: Some(gpu.into()) };
        let cases = [
            ("amd_off", c("amd", "AMD Radeon RX 9070 GRE", None, None, false), true),
            ("amd_on", c("amd", "AMD Radeon RX 9070 GRE", Some((3840, 2160)), Some((3840, 2160)), false), false),
            ("nvidia_off", c("nvidia", "NVIDIA GeForce RTX 4070", None, None, false), true),
            ("nvidia_small", c("nvidia", "NVIDIA GeForce RTX 4070", None, Some((3840, 2160)), false), true),
            ("big_screen", c("nvidia", "NVIDIA GeForce RTX 4070", None, None, true), false),
            ("intel", c("intel", "Intel(R) UHD Graphics 770", None, None, false), false),
        ];
        for (name, check, button) in cases {
            app.ultra.req += 1;
            app.ultra_got(app.ultra.req - 1, c("other", "late", None, None, false));
            assert!(app.ultra.check.as_ref().is_none_or(|c| c.gpu.as_deref() != Some("late")));
            app.ultra_got(app.ultra.req, check);
            let mut ui = UserInterface::build(container(app.ultra_panel()).padding(20), Size::new(w as f32, h as f32), Cache::new(), &mut r);
            let mut msgs = Vec::new();
            for y in (4..h).step_by(8) {
                for x in (4..w / 2).step_by(16) {
                    let at = Point::new(x as f32, y as f32);
                    for e in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
                        ui.update(&[Event::Mouse(e)], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut msgs);
                    }
                }
            }
            assert_eq!(msgs.iter().any(|m| matches!(m, Msg::Clip(CMsg::UltraAsk))), button, "{name}");
            if let Some(o) = &out {
                ui.update(&[Event::Window(window::Event::RedrawRequested(Instant::now() + Duration::from_secs(1)))], mouse::Cursor::Unavailable, &mut r, &mut iced::advanced::clipboard::Null, &mut Vec::new());
                ui.draw(&mut r, &iced::Theme::Dark, &Style { text_color: col(TEXT) }, mouse::Cursor::Unavailable);
                let px = r.screenshot(Size::new(w, h), 1.0, col(crate::PANEL));
                ::image::RgbaImage::from_raw(w, h, px).unwrap().save(format!("{o}/ultra_{name}.png")).unwrap();
            }
        }
    }
}
