// Hint over the game while recording: "press F10", "REC clip 2 of 3", "recording done".
// It's a separate process of the same app (clipforge-native --overlay): a small borderless always-on-top
// window that never takes focus or clicks (the game stays active). State comes as JSON lines on stdin:
// {phase,key,title,clip,total,pct,x,y,w,h} with the game window position, or null to hide. stdin closing means exit.
use crate::{ACC, DIM, INK_DARK, LINE, MONO, MONO_B, RED, TEAL, TEXT, UI, UI_B, ca, col, grad};
use clipforge_core::rec::overlay::{OverlayState, Rect};
use iced::futures::channel::mpsc;
use iced::futures::{SinkExt, StreamExt};
use iced::widget::{Space, column, container, row, text};
use iced::{Background, Border, Element, Length, Shadow, Size, Subscription, Task, Theme, Vector};
use serde_json::Value;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const TITLE: &str = "FragLight overlay";
const W: f32 = 720.0;
const H: f32 = 92.0;

// ---------- app side: the hint process ----------

static CHILD: Mutex<Option<Child>> = Mutex::new(None);

/// Send state to the hint (starts its process on first show)
pub fn feed(o: &Option<(OverlayState, Rect)>) {
    let Ok(mut g) = CHILD.lock() else { return };
    let line = match o {
        Some((s, r)) => serde_json::json!({ "phase": s.phase, "key": s.key, "title": s.title, "clip": s.clip, "total": s.total, "pct": s.pct, "x": r.0, "y": r.1, "w": r.2, "h": r.3 }).to_string(),
        None if g.is_none() => return,
        None => "null".into(),
    };
    if g.is_none() {
        let Ok(exe) = std::env::current_exe() else { return };
        let mut c = Command::new(exe);
        c.arg("--overlay").env("CLIPFORGE_LANG", clipforge_core::i18n::code()).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        match c.spawn() {
            Ok(ch) => *g = Some(ch),
            Err(_) => return,
        }
    }
    let ok = g.as_mut().and_then(|c| c.stdin.as_mut()).is_some_and(|i| writeln!(i, "{line}").and_then(|_| i.flush()).is_ok());
    if !ok {
        kill_locked(&mut g);
    }
}

/// Remove the hint entirely (recording ended, error, stopped)
pub fn kill() {
    if let Ok(mut g) = CHILD.lock() {
        kill_locked(&mut g);
    }
}

fn kill_locked(g: &mut Option<Child>) {
    if let Some(mut c) = g.take() {
        drop(c.stdin.take()); // closing stdin makes the process exit on its own
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            if matches!(c.try_wait(), Ok(None)) {
                let _ = c.kill();
            }
            let _ = c.wait();
        });
    }
}

// ---------- the hint process ----------

#[derive(Clone, Debug, PartialEq)]
struct St {
    phase: String,
    key: String,
    title: String,
    clip: u64,
    total: u64,
    pct: f32,
}

#[derive(Clone, Debug)]
enum OMsg {
    State(Option<(St, Rect)>),
    Tick,
    Eof,
}

struct Ov {
    st: Option<St>,
    born: Instant,
    #[cfg(windows)]
    hwnd: Option<isize>,
}

fn stdin_events() -> impl iced::futures::Stream<Item = OMsg> {
    iced::stream::channel(16, async |mut out: mpsc::Sender<OMsg>| {
        let (tx, mut rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            let mut line = String::new();
            let stdin = std::io::stdin();
            loop {
                line.clear();
                match stdin.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        let _ = tx.unbounded_send(OMsg::Eof);
                        break;
                    }
                    Ok(_) => {
                        let v: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                        let m = v.is_object().then(|| {
                            let i = |k: &str| v[k].as_i64().unwrap_or(0) as i32;
                            let st = St {
                                phase: v["phase"].as_str().unwrap_or("wait").to_string(),
                                key: v["key"].as_str().unwrap_or("F10").to_string(),
                                title: v["title"].as_str().unwrap_or_default().to_string(),
                                clip: v["clip"].as_u64().unwrap_or(1),
                                total: v["total"].as_u64().unwrap_or(1),
                                pct: v["pct"].as_f64().unwrap_or(0.0) as f32,
                            };
                            (st, (i("x"), i("y"), i("w"), i("h")))
                        });
                        let _ = tx.unbounded_send(OMsg::State(m));
                    }
                }
            }
        });
        while let Some(m) = rx.next().await {
            if out.send(m).await.is_err() {
                break;
            }
        }
    })
}

pub fn run() -> iced::Result {
    let settings = iced::window::Settings {
        size: Size::new(W, H),
        position: iced::window::Position::Specific(iced::Point::new(-4000.0, -4000.0)),
        resizable: false,
        decorations: false,
        visible: false,
        level: iced::window::Level::AlwaysOnTop,
        platform_specific: iced::window::settings::PlatformSpecific {
            skip_taskbar: true,
            undecorated_shadow: true,
            drag_and_drop: false,
            corner_preference: iced::window::settings::platform::CornerPreference::Round,
        },
        ..Default::default()
    };
    let mut app = iced::application(
        || {
            let pass = iced::window::oldest().and_then(iced::window::enable_mouse_passthrough);
            (Ov { st: None, born: Instant::now(), #[cfg(windows)] hwnd: None }, pass)
        },
        Ov::update,
        Ov::view,
    )
    .title(TITLE)
    .subscription(Ov::subscription)
    .theme(|_: &Ov| Theme::custom("FragLight overlay".to_string(), iced::theme::Palette { background: col(0x101016), text: col(TEXT), primary: col(ACC), success: col(TEAL), warning: col(ACC), danger: col(RED) }))
    .default_font(UI)
    .window(settings)
    .antialiasing(true);
    for f in [
        &include_bytes!("../fonts/Inter-Regular.ttf")[..],
        &include_bytes!("../fonts/Inter-SemiBold.ttf")[..],
        &include_bytes!("../fonts/Inter-Bold.ttf")[..],
        &include_bytes!("../fonts/JetBrainsMono-Regular.ttf")[..],
        &include_bytes!("../fonts/JetBrainsMono-Bold.ttf")[..],
    ] {
        app = app.font(f);
    }
    app.run()
}

impl Ov {
    fn update(&mut self, m: OMsg) -> Task<OMsg> {
        match m {
            OMsg::Eof => return iced::exit(),
            OMsg::Tick => {}
            OMsg::State(s) => {
                match &s {
                    Some((st, r)) => {
                        if self.st.as_ref().map(|o| &o.phase) != Some(&st.phase) {
                            self.born = Instant::now();
                        }
                        self.st = Some(st.clone());
                        self.place(Some(*r));
                    }
                    None => self.place(None),
                }
            }
        }
        Task::none()
    }

    /// The window sits centered over the game window, 24 px from the top; hidden when the game isn't in front.
    /// We move it ourselves through Win32 and show it without activating, so the game keeps focus
    #[cfg(windows)]
    fn place(&mut self, r: Option<Rect>) {
        use windows_sys::Win32::Foundation::{HWND, RECT};
        use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        if self.hwnd.is_none() {
            let t: Vec<u16> = TITLE.encode_utf16().chain(Some(0)).collect();
            let h = unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) };
            if h.is_null() {
                return;
            }
            unsafe {
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                SetWindowLongPtrW(h, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST) as isize);
            }
            self.hwnd = Some(h as isize);
        }
        let h = self.hwnd.unwrap() as HWND;
        unsafe {
            match r {
                None => {
                    ShowWindow(h, SW_HIDE);
                }
                Some((x, y, w, _)) => {
                    let mut wr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    GetWindowRect(h, &mut wr);
                    let ww = wr.right - wr.left;
                    let k = GetDpiForWindow(h).max(96) as i32;
                    let (px, py) = (x + (w - ww) / 2, y + 24 * k / 96);
                    SetWindowPos(h, HWND_TOPMOST, px, py, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                }
            }
        }
    }
    #[cfg(not(windows))]
    fn place(&mut self, _r: Option<Rect>) {}

    fn subscription(&self) -> Subscription<OMsg> {
        let mut s = vec![Subscription::run(stdin_events)];
        // blinking REC dot and the "pressing" key
        if self.st.as_ref().is_some_and(|s| s.phase == "rec" || s.phase == "wait") {
            s.push(iced::time::every(Duration::from_millis(50)).map(|_| OMsg::Tick));
        }
        Subscription::batch(s)
    }

    fn view(&self) -> Element<'_, OMsg> {
        let Some(st) = &self.st else { return Space::new().into() };
        let (accent, body): (iced::Color, Element<OMsg>) = match st.phase.as_str() {
            "done" => (col(TEAL), self.done()),
            "rec" => (col(RED), self.rec(st)),
            "load" => (col(ACC), self.load(st)),
            _ => (col(ACC), self.wait(st)),
        };
        let strip = container(Space::new()).width(4).height(Length::Fill).style(move |_: &Theme| container::Style {
            background: Some(if accent == col(ACC) { grad(1.0) } else { Background::Color(accent) }),
            ..Default::default()
        });
        container(row![strip, container(body).padding([0, 22]).center_y(Length::Fill).width(Length::Fill)])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_: &Theme| container::Style {
                background: Some(Background::Gradient(iced::Gradient::Linear(
                    iced::gradient::Linear::new(iced::Radians(std::f32::consts::FRAC_PI_2)).add_stop(0.0, ca(0x1c1830, 1.0)).add_stop(0.45, ca(0x121219, 1.0)).add_stop(1.0, ca(0x0e0e13, 1.0)),
                ))),
                border: Border { color: col(LINE), width: 1.0, radius: 0.0.into() },
                ..Default::default()
            })
            .into()
    }

    /// A keycap that "presses" itself every 1.6 s: it sinks, the bottom edge squashes, a glow spreads out
    fn keycap(label: String, t: f32) -> Element<'static, OMsg> {
        let c = (t % 1.6) / 1.6;
        let ease = |x: f32| x * x * (3.0 - 2.0 * x);
        let press = if c < 0.7 { 0.0 } else if c < 0.8 { ease((c - 0.7) / 0.1) } else { ease(1.0 - (c - 0.8) / 0.2) };
        let ring = if c < 0.7 { 0.0 } else { (c - 0.7) / 0.3 };
        let edge = 5.0 - 3.0 * press;
        let face = container(text(label).font(MONO_B).size(24).color(col(INK_DARK))).padding([10, 18]).style(|_: &Theme| container::Style {
            background: Some(grad(1.0)),
            border: Border { radius: 8.0.into(), ..Default::default() },
            ..Default::default()
        });
        let cap = container(face).padding(iced::Padding { top: 0.0, right: 0.0, bottom: edge, left: 0.0 }).style(move |_: &Theme| container::Style {
            background: Some(Background::Color(col(0x4b3bb0))),
            border: Border { radius: 9.0.into(), ..Default::default() },
            shadow: Shadow { color: ca(0x8f7dff, 0.5 * (1.0 - ring) + 0.25 * (1.0 - press)), offset: Vector::ZERO, blur_radius: 12.0 + 18.0 * ring },
            ..Default::default()
        });
        column![Space::new().height(3.0 * press), cap].height(56).into()
    }

    fn wait(&self, st: &St) -> Element<'_, OMsg> {
        let head = row![
            text(t!("The demo is loaded, press ")).font(UI_B).size(19).color(col(TEXT)),
            text(st.key.clone()).font(MONO_B).size(19).color(col(ACC)),
        ];
        let sub = text(t!("recording will start · clips: {n} · this hint won't be in the video", n = st.total)).font(MONO).size(12.5).color(col(DIM));
        row![Self::keycap(st.key.clone(), self.born.elapsed().as_secs_f32()), column![head, sub].spacing(6)].spacing(20).align_y(iced::Alignment::Center).into()
    }

    /// The demo is still loading: the key does nothing yet, so the keycap stands still
    fn load(&self, st: &St) -> Element<'_, OMsg> {
        let head = text(t!("The demo is loading in CS2...")).font(UI_B).size(19).color(col(TEXT));
        let sub = text(t!("{key} will work once the demo plays · clips: {n}", key = st.key, n = st.total)).font(MONO).size(12.5).color(col(DIM));
        row![Self::keycap(st.key.clone(), 0.0), column![head, sub].spacing(6)].spacing(20).align_y(iced::Alignment::Center).into()
    }

    fn rec(&self, st: &St) -> Element<'_, OMsg> {
        let t = self.born.elapsed().as_secs_f32();
        let a = 0.45 + 0.55 * (0.5 + 0.5 * (t * std::f32::consts::PI * 1.6).cos());
        let dot = container(Space::new().width(12).height(12)).style(move |_: &Theme| container::Style {
            background: Some(Background::Color(ca(RED, a))),
            border: Border { radius: 6.0.into(), ..Default::default() },
            shadow: Shadow { color: ca(RED, 0.7 * a), offset: Vector::ZERO, blur_radius: 12.0 },
            ..Default::default()
        });
        let pct = st.pct.clamp(0.0, 100.0);
        let track = container(
            row![
                container(Space::new()).width(Length::FillPortion((pct * 10.0).round().max(1.0) as u16)).height(6).style(|_: &Theme| container::Style {
                    background: Some(grad(1.0)),
                    border: Border { radius: 3.0.into(), ..Default::default() },
                    ..Default::default()
                }),
                Space::new().width(Length::FillPortion(((100.0 - pct) * 10.0).round().max(1.0) as u16)),
            ]
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .style(|_: &Theme| container::Style { background: Some(Background::Color(ca(0xffffff, 0.08))), border: Border { radius: 3.0.into(), ..Default::default() }, ..Default::default() });
        let head = row![
            dot,
            text("REC").font(MONO_B).size(17).color(col(RED)),
            text(if st.title.is_empty() { t!("clip {i} of {n}", i = st.clip, n = st.total) } else { st.title.clone() }).font(UI_B).size(19).color(col(TEXT)),
            Space::new().width(Length::Fill),
            text(format!("{pct:.0}%")).font(MONO_B).size(17).color(col(ACC)),
        ]
        .spacing(12)
        .align_y(iced::Alignment::Center);
        let sub = text(t!("you can switch to another window, recording keeps going")).font(MONO).size(12.5).color(col(DIM));
        column![head, track, sub].spacing(8).into()
    }

    fn done(&self) -> Element<'_, OMsg> {
        let check = container(text("✓").font(UI_B).size(22).color(col(INK_DARK))).center_x(42).center_y(42).style(|_: &Theme| container::Style {
            background: Some(Background::Color(col(TEAL))),
            border: Border { radius: 21.0.into(), ..Default::default() },
            shadow: Shadow { color: ca(TEAL, 0.5), offset: Vector::ZERO, blur_radius: 16.0 },
            ..Default::default()
        });
        let head = text(t!("Recording done")).font(UI_B).size(19).color(col(TEXT));
        let sub = text(t!("the app will assemble the video now, progress is in the FragLight window")).font(MONO).size(12.5).color(col(DIM));
        row![check, column![head, sub].spacing(6)].spacing(18).align_y(iced::Alignment::Center).into()
    }
}
