// Notifications in the bottom-right corner of the screen: "Highlight ready" with a frame from the clip and
// text ones from the game (match highlights, session summary). A separate process of the same app
// (clipforge-native --toast): always on top and never steals focus, so you can stay in the game. Lives 10 s,
// paused while the cursor is over it. Content comes as JSON lines on stdin; "open Home" is a `home` line on stdout.
use crate::{ACC, DIM, INK_DARK, LINE, LINE_HI, MONO, MONO_B, TEAL, TEXT, UI, UI_B, UI_M, ca, col, grad, white};
use iced::futures::channel::mpsc;
use iced::futures::{SinkExt, StreamExt};
use iced::widget::{Space, column, container, image, mouse_area, row, stack, text};
use iced::{Background, Border, Color, Element, Length, Shadow, Size, Subscription, Task, Theme, Vector, mouse};
use serde_json::Value;
use std::io::{BufRead, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const TITLE: &str = "FragLight toast";
const W: f32 = 420.0;
const H: f32 = 168.0;
const MARGIN: i32 = 16;
const LIFE: f32 = 10.0;

// ---------- app side ----------

static CHILD: Mutex<Option<Child>> = Mutex::new(None);
static ALIVE: AtomicBool = AtomicBool::new(false);
    /// what was clicked in the notification (home opens Home)
static ACTIONS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn alive() -> bool {
    ALIVE.load(Ordering::SeqCst)
}

pub fn take_actions() -> Vec<String> {
    ACTIONS.lock().map(|mut a| std::mem::take(&mut *a)).unwrap_or_default()
}

fn send(v: Value) {
    let Ok(mut g) = CHILD.lock() else { return };
    if !alive() {
        if let Some(mut c) = g.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    if g.is_none() {
        let Ok(exe) = std::env::current_exe() else { return };
        let mut c = Command::new(exe);
        c.arg("--toast").env("CLIPFORGE_LANG", clipforge_core::i18n::code()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let Ok(mut ch) = c.spawn() else { return };
        ALIVE.store(true, Ordering::SeqCst);
        if let Some(out) = ch.stdout.take() {
            std::thread::spawn(move || {
                for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                    if let Ok(mut a) = ACTIONS.lock() {
                        a.push(l.trim().to_string());
                    }
                }
                ALIVE.store(false, Ordering::SeqCst);
            });
        }
        *g = Some(ch);
    }
    let ok = g.as_mut().and_then(|c| c.stdin.as_mut()).is_some_and(|i| writeln!(i, "{v}").and_then(|_| i.flush()).is_ok());
    if !ok {
        if let Some(mut c) = g.take() {
            let _ = c.kill();
        }
        ALIVE.store(false, Ordering::SeqCst);
    }
}

/// Text notification; action "home" makes the Open button go to Home
pub fn note(tag: &str, title: &str, sub: &str, action: &str) {
    send(serde_json::json!({ "note": { "tag": tag, "title": title, "sub": sub, "action": action } }));
}

/// "Highlight ready": a frame from the end of the clip and its duration via ffmpeg, in the background (cached in .clipforge_thumbs)
pub fn clips(hlae: String, paths: Vec<(String, String)>) {
    let Some((path, name)) = paths.last().cloned() else { return };
    let n = paths.len();
    std::thread::spawn(move || {
        let (thumb, dur) = thumb(&hlae, &path).unwrap_or_default();
        send(serde_json::json!({ "clip": { "path": path, "name": name, "n": n, "thumb": thumb, "dur": dur } }));
    });
}

fn thumb(hlae: &str, path: &str) -> Option<(String, f64)> {
    clipforge_core::gallery::thumb(hlae, path)
}

// ---------- the notification process ----------

#[derive(Clone, Debug)]
enum TMsg {
    Data(Value),
    Tick,
    Hover(bool),
    HoverBtn(u8, bool),
    Close,
    Watch,
    Folder,
    Home,
    Eof,
}

struct Toast {
    data: Value,
    /// seconds of life left and when the countdown last ran
    left: f32,
    last: Instant,
    paused: bool,
    born: Instant,
    leaving: Option<Instant>,
    hover: [f32; 3],
    #[cfg(windows)]
    hwnd: Option<isize>,
}

fn stdin_events() -> impl iced::futures::Stream<Item = TMsg> {
    iced::stream::channel(16, async |mut out: mpsc::Sender<TMsg>| {
        let (tx, mut rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            for l in std::io::stdin().lock().lines() {
                match l {
                    Ok(l) => {
                        if let Ok(v) = serde_json::from_str::<Value>(l.trim()) {
                            let _ = tx.unbounded_send(TMsg::Data(v));
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.unbounded_send(TMsg::Eof);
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
            let now = Instant::now();
            (Toast { data: Value::Null, left: LIFE, last: now, paused: false, born: now, leaving: None, hover: [0.0; 3], #[cfg(windows)] hwnd: None }, Task::none())
        },
        Toast::update,
        Toast::view,
    )
    .title(TITLE)
    .subscription(Toast::subscription)
    .theme(|_: &Toast| Theme::custom("FragLight toast".to_string(), iced::theme::Palette { background: col(0x101016), text: col(TEXT), primary: col(ACC), success: col(TEAL), warning: col(ACC), danger: col(0xff5f6d) }))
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

fn fmt_dur(s: f64) -> String {
    if s <= 0.0 { String::new() } else { format!("{}:{:02}", (s / 60.0).floor() as u64, (s % 60.0).floor() as u64) }
}

/// "2026-12-09 14-03-11 R15 4K …" → round and kills; "… reel 3 clips" → a reel
fn parse_name(name: &str) -> (Option<u32>, u32, u32) {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let w: Vec<&str> = stem.split(' ').collect();
    let round = w.iter().find_map(|x| x.strip_prefix('R').and_then(|n| n.parse().ok()));
    let kills = w.iter().find_map(|x| x.strip_suffix('K').and_then(|n| n.parse().ok()).filter(|&k: &u32| k <= 5)).unwrap_or(0);
    let reel = w.windows(3).find(|x| x[0] == "reel" && x[2].starts_with("clips")).and_then(|x| x[1].parse().ok()).unwrap_or(0);
    (round, kills, reel)
}

impl Toast {
    fn update(&mut self, m: TMsg) -> Task<TMsg> {
        let now = Instant::now();
        match m {
            TMsg::Eof => return iced::exit(),
            TMsg::Data(v) => {
                let fresh = self.data.is_null();
                self.data = v;
                self.left = LIFE;
                self.last = now;
                self.leaving = None;
                if fresh {
                    self.born = now;
                }
                self.place();
                chime();
            }
            TMsg::Tick => {
                if let Some(t) = self.leaving {
                    if t.elapsed().as_secs_f32() > 0.28 {
                        return iced::exit();
                    }
                } else if !self.paused && !self.data.is_null() {
                    self.left -= now.duration_since(self.last).as_secs_f32();
                    if self.left <= 0.0 {
                        self.leaving = Some(now);
                    }
                }
                self.last = now;
                for h in &mut self.hover {
                    *h = h.clamp(0.0, 1.0);
                }
            }
            TMsg::Hover(on) => {
                self.paused = on;
                self.last = now;
            }
            TMsg::HoverBtn(i, on) => self.hover[i as usize] = if on { 1.0 } else { 0.0 },
            TMsg::Close => self.leaving = Some(now),
            TMsg::Watch => {
                if let Some(p) = self.data["clip"]["path"].as_str() {
                    let _ = Command::new("explorer").arg(p).spawn();
                }
                self.leaving = Some(now);
            }
            TMsg::Folder => {
                if let Some(p) = self.data["clip"]["path"].as_str() {
                    let _ = clipforge_core::gallery::reveal(p);
                }
                self.leaving = Some(now);
            }
            TMsg::Home => {
                println!("home");
                let _ = std::io::stdout().flush();
                self.leaving = Some(now);
            }
        }
        Task::none()
    }

    /// bottom-right corner of the primary monitor's work area (above the taskbar), shown without activation
    #[cfg(windows)]
    fn place(&mut self) {
        use windows_sys::Win32::Foundation::RECT;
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
        let h = self.hwnd.unwrap() as windows_sys::Win32::Foundation::HWND;
        unsafe {
            let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
            let mut wr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetWindowRect(h, &mut wr);
            let k = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(h).max(96) as i32;
            let m = MARGIN * k / 96;
            let (x, y) = (area.right - (wr.right - wr.left) - m, area.bottom - (wr.bottom - wr.top) - m);
            SetWindowPos(h, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }
    #[cfg(not(windows))]
    fn place(&mut self) {}

    fn subscription(&self) -> Subscription<TMsg> {
        let mut s = vec![Subscription::run(stdin_events)];
        if !self.data.is_null() {
            s.push(iced::time::every(Duration::from_millis(33)).map(|_| TMsg::Tick));
        }
        Subscription::batch(s)
    }

    fn btn<'a>(&self, i: u8, label: &'a str, main: bool, msg: TMsg) -> Element<'a, TMsg> {
        let h = self.hover[i as usize];
        let body: Element<TMsg> = if main {
            row![text("▶").size(11).color(col(INK_DARK)), text(label).font(UI_B).size(13).color(col(INK_DARK)).wrapping(text::Wrapping::None)].spacing(7).align_y(iced::Alignment::Center).into()
        } else {
            text(label).font(UI_M).size(13).color(col(TEXT)).wrapping(text::Wrapping::None).into()
        };
        // both buttons share the row equally and have the same height: a long label used to wrap to two lines
        let b = container(body).padding([0, 10]).width(Length::Fill).height(34).center_x(Length::Fill).center_y(34).style(move |_: &Theme| {
            if main {
                container::Style {
                    background: Some(grad(1.0)),
                    border: Border { radius: 10.0.into(), ..Default::default() },
                    shadow: Shadow { color: ca(0x7c6cff, 0.35 + 0.25 * h), offset: Vector::new(0.0, 3.0), blur_radius: 12.0 + 6.0 * h },
                    ..Default::default()
                }
            } else {
                container::Style {
                    background: Some(Background::Color(white(0.04 + 0.04 * h))),
                    border: Border { color: if h > 0.0 { ca(ACC, 0.6) } else { col(LINE_HI) }, width: 1.0, radius: 10.0.into() },
                    ..Default::default()
                }
            }
        });
        mouse_area(b).on_press(msg).on_enter(TMsg::HoverBtn(i, true)).on_exit(TMsg::HoverBtn(i, false)).interaction(mouse::Interaction::Pointer).into()
    }

    fn view(&self) -> Element<'_, TMsg> {
        if self.data.is_null() {
            return Space::new().into();
        }
        // appearing: slides in from the right; leaving: slides back out
        let t_in = (self.born.elapsed().as_secs_f32() / 0.3).min(1.0);
        let t_out = self.leaving.map_or(0.0, |t| (t.elapsed().as_secs_f32() / 0.28).min(1.0));
        let ease = |x: f32| 1.0 - (1.0 - x).powi(3);
        let dx = (1.0 - ease(t_in)) * 40.0 + ease(t_out) * 40.0;

        let note = &self.data["note"];
        let is_note = note.is_object();
        let accent = if is_note { col(ACC) } else { col(TEAL) };
        let body: Element<TMsg> = if is_note { self.note_body(note) } else { self.clip_body(&self.data["clip"]) };

        let close = mouse_area(container(text("✕").size(12).color(col(DIM))).padding([4, 7]))
            .on_press(TMsg::Close)
            .interaction(mouse::Interaction::Pointer);
        let frac = (self.left / LIFE).clamp(0.0, 1.0);
        let life = row![
            container(Space::new()).width(Length::FillPortion((frac * 1000.0).max(1.0) as u16)).height(2).style(move |_: &Theme| container::Style {
                background: Some(if is_note { grad(1.0) } else { Background::Color(col(TEAL)) }),
                ..Default::default()
            }),
            Space::new().width(Length::FillPortion(((1.0 - frac) * 1000.0).max(1.0) as u16)),
        ];
        let strip = container(Space::new()).width(3).height(Length::Fill).style(move |_: &Theme| container::Style {
            background: Some(if is_note { grad(1.0) } else { Background::Color(accent) }),
            ..Default::default()
        });
        let panel = column![
            row![strip, container(body).padding([16, 18]).width(Length::Fill).height(Length::Fill).center_y(Length::Fill)].height(Length::Fill),
            life,
        ];
        let card = container(stack![panel, container(close).width(Length::Fill).align_x(iced::Alignment::End).padding(8)])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_: &Theme| container::Style {
                background: Some(Background::Gradient(iced::Gradient::Linear(
                    iced::gradient::Linear::new(iced::Radians(std::f32::consts::FRAC_PI_2)).add_stop(0.0, ca(0x1a1730, 1.0)).add_stop(0.5, ca(0x121219, 1.0)).add_stop(1.0, ca(0x0e0e13, 1.0)),
                ))),
                border: Border { color: col(LINE), width: 1.0, radius: 0.0.into() },
                ..Default::default()
            });
        let card = crate::shift::shift(card, Vector::new(dx, 0.0));
        mouse_area(card).on_enter(TMsg::Hover(true)).on_exit(TMsg::Hover(false)).into()
    }

    fn note_body<'a>(&self, n: &'a Value) -> Element<'a, TMsg> {
        let s = |k: &str| n[k].as_str().unwrap_or("").to_string();
        let badge = container(text("★").size(20).color(col(INK_DARK))).center_x(44).center_y(44).style(|_: &Theme| container::Style {
            background: Some(grad(1.0)),
            border: Border { radius: 22.0.into(), ..Default::default() },
            shadow: Shadow { color: ca(0x8f7dff, 0.5), offset: Vector::ZERO, blur_radius: 16.0 },
            ..Default::default()
        });
        let mut col_ = column![
            text(s("tag").to_uppercase()).font(MONO_B).size(10.5).color(col(ACC)),
            text(s("title")).font(UI_B).size(17).color(Color::WHITE),
            text(s("sub")).font(MONO).size(11.5).color(col(DIM)),
        ]
        .spacing(5);
        if !s("action").is_empty() {
            col_ = col_.push(Space::new().height(4)).push(self.btn(0, t!("Open"), true, TMsg::Home));
        }
        row![badge, col_].spacing(16).align_y(iced::Alignment::Center).into()
    }

    fn clip_body<'a>(&self, c: &'a Value) -> Element<'a, TMsg> {
        let name = c["name"].as_str().unwrap_or("");
        let (round, kills, reel) = parse_name(name);
        let n = c["n"].as_u64().unwrap_or(1);
        let thumb_path = c["thumb"].as_str().unwrap_or("");
        let pic: Element<TMsg> = if thumb_path.is_empty() {
            container(Space::new()).width(Length::Fill).height(Length::Fill).style(|_: &Theme| container::Style { background: Some(Background::Color(white(0.05))), ..Default::default() }).into()
        } else {
            image(image::Handle::from_path(thumb_path)).width(Length::Fill).height(Length::Fill).content_fit(iced::ContentFit::Cover).into()
        };
        let mut thumb = stack![pic];
        if kills > 0 {
            let label = if kills >= 5 { "ACE".to_string() } else { format!("{kills}K") };
            let hot = kills >= 4;
            let badge = container(text(label).font(MONO_B).size(11).color(col(INK_DARK))).padding([2, 7]).style(move |_: &Theme| container::Style {
                background: Some(if hot { grad(1.0) } else { Background::Color(col(TEAL)) }),
                border: Border { radius: 6.0.into(), ..Default::default() },
                ..Default::default()
            });
            thumb = thumb.push(container(badge).padding(6).width(Length::Fill).align_x(iced::Alignment::End));
        }
        let thumb = container(thumb).width(150).height(96).clip(true).style(|_: &Theme| container::Style {
            border: Border { color: col(LINE_HI), width: 1.0, radius: 8.0.into() },
            ..Default::default()
        });
        let mut sub: Vec<String> = Vec::new();
        if reel > 0 {
                sub.push(format!("{} · {}", t!("Reel"), clipforge_core::i18n::plural(reel as u64, "{n} clip", "{n} clips")));
        } else if let Some(r) = round {
                sub.push(t!("Round {r}", r));
        }
        if kills >= 5 {
            sub.push(t!("ace").into());
        } else if kills > 0 {
                    sub.push(clipforge_core::i18n::plural(kills as u64, "{n} kill", "{n} kills"));
        }
        let d = fmt_dur(c["dur"].as_f64().unwrap_or(0.0));
        if !d.is_empty() {
            sub.push(d);
        }
        let sub = if sub.is_empty() { name.to_string() } else { sub.join(" · ") };
        let title = if n > 1 { clipforge_core::i18n::plural(n as u64, "{n} highlight ready", "{n} highlights ready") } else { t!("Highlight ready").into() };
        let info = column![
            text(t!("FRAGLIGHT · DONE")).font(MONO_B).size(10.5).color(col(TEAL)),
            text(title).font(UI_B).size(17).color(Color::WHITE),
            text(sub).font(MONO).size(11.5).color(col(DIM)),
            Space::new().height(4),
            row![self.btn(1, t!("Watch"), true, TMsg::Watch), self.btn(2, t!("In folder"), false, TMsg::Folder)].spacing(8),
        ]
        .spacing(5)
        .width(Length::Fill);
        row![thumb, info].spacing(16).align_y(iced::Alignment::Center).into()
    }
}

/// A short soft "ding": two decaying tones, no sound files
#[cfg(windows)]
fn chime() {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    static WAV: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let wav = WAV.get_or_init(|| {
        let rate = 44_100u32;
        let len = (rate as f32 * 0.75) as usize;
        let mut pcm = vec![0f32; len];
        for (f, t0) in [(880.0f32, 0.0f32), (1320.0, 0.09)] {
            let s0 = (t0 * rate as f32) as usize;
            for (i, v) in pcm.iter_mut().enumerate().skip(s0) {
                let t = (i - s0) as f32 / rate as f32;
                let env = if t < 0.01 { t / 0.01 } else { (-(t - 0.01) * 7.5).exp() };
                *v += (t * f * std::f32::consts::TAU).sin() * env * 0.12;
            }
        }
        let data: Vec<u8> = pcm.iter().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let mut w = Vec::with_capacity(44 + data.len());
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * 2).to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data.len() as u32).to_le_bytes());
        w.extend_from_slice(&data);
        w
    });
    unsafe {
        PlaySoundW(wav.as_ptr().cast(), std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}
#[cfg(not(windows))]
fn chime() {}
