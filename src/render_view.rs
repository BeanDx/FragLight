// Starting a render from the Render step: system check (warnings ask first), closing a running CS2
// (asks too), background prep (HLAE, ffmpeg, ReShade, skins) and recording (core::job → rec::render).
// Recording progress comes as rec::host::Ev events into a queue that the window drains on a timer.
use crate::{App, H, Msg, blocking, ca, col, fade, white};
use crate::{ACC, DIM, LINE, LINE_HI, MONO, TEXT, UI_M};
use clipforge_core::job::{self, Input, Issue};
use clipforge_core::rec::host::{Ev, Sink};
use clipforge_core::rec::overlay::OverlayState;
use clipforge_core::rec::steps::{Parts, Plan, Steps};
use clipforge_core::rec::toast::ToastData;
use iced::widget::{column, container, mouse_area, row, space, text};
use iced::{Background, Border, Color, Element, Length, Task, mouse};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HV_GO: u32 = 0;
const HV_STOP: u32 = 1;
const HV_YES: u32 = 2;
const HV_NO: u32 = 3;
const HV_FOLDER: u32 = 4;
const HV_GALLERY: u32 = 5;
const HV_CLIP: u32 = 10; // +i

/// Events from the render's background threads; the window drains them every 200 ms
static QUEUE: Mutex<Vec<REv>> = Mutex::new(Vec::new());

#[derive(Debug, Clone)]
pub enum REv {
    Ev(Ev),
    Stage(String),
    /// prep finished: recording started or an error
    Started(Result<(), String>),
}

fn push(e: REv) {
    if let Ok(mut q) = QUEUE.lock() {
        q.push(e);
    }
}

#[derive(Debug, Clone)]
pub enum RMsg {
    Start,
    Checked(Result<(Vec<Issue>, bool), String>),
    /// agreed to the warnings / to closing CS2
    Confirm,
    Cancel,
    Poll,
    Stop,
    Open(String),
    Folder,
}

/// What we're waiting on from the user before starting
#[derive(Debug, Clone)]
enum Ask {
    Warnings(Vec<String>, bool),
    CloseCs2,
}

#[derive(Default)]
pub struct RenderUi {
    pub running: bool,
    checking: bool,
    pub(crate) stage: String,
    pub(crate) progress: f32,
    /// what the render is doing; stays after its end
    pub(crate) steps: Option<Steps>,
    pub(crate) error: Option<String>,
    warning: Option<String>,
    ask: Option<Ask>,
    pub(crate) overlay: Option<OverlayState>,
    pub(crate) download: Option<(String, f64, f64)>,
    done: Option<ToastData>,
    stop: Arc<AtomicBool>,
}

impl RenderUi {
    pub(crate) fn stop_asked(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn end_steps(&mut self, ok: bool) {
        if let Some(s) = &mut self.steps {
            s.end(ok, std::time::Instant::now());
        }
    }
}

impl App {
    pub(crate) fn render_input(&self) -> Option<Input> {
        // a reel: other demos' moments first, then what's picked in the open one
        let mut sources = job::Source::from_reel(&self.demo.others());
        if let Some((parsed, players)) = self.demo.targets() {
            for (player, rounds) in players {
                // the saved choice: the Skins step may be showing someone else's right now
                let choice = clipforge_core::skincat::choice(&parsed.path, &player.id);
                sources.push(job::Source::of(parsed, &player.id, rounds, choice).ok()?);
            }
        }
        if sources.is_empty() {
            return None;
        }
        let p = &self.settings.paths;
        Some(Input {
            sources,
            order: self.demo.order(),
            clip: self.clip.clone(),
            hlae: p.hlae.clone(),
            cs2: p.cs2.clone(),
            out: p.out.clone(),
            start_key: self.settings.start_key.clone(),
            gpu: self.gpu.clone().flatten(),
        })
    }

    pub(crate) fn render_update(&mut self, m: RMsg) -> Task<Msg> {
        self.now = std::time::Instant::now();
        let r = &mut self.rend;
        match m {
            RMsg::Start => {
                if r.running || r.checking {
                    return Task::none();
                }
                let Some(inp) = self.render_input() else { return Task::none() };
                let r = &mut self.rend;
                r.checking = true;
                r.error = None;
                r.warning = None;
                r.done = None;
                r.ask = None;
                return Task::perform(blocking(move || job::check(&inp).map(|i| (i, job::cs2_running()))), |x| Msg::Render(RMsg::Checked(x)));
            }
            RMsg::Checked(res) => {
                r.checking = false;
                match res {
                    Err(e) => r.error = Some(e),
                    Ok((issues, cs2)) => {
                        let errs: Vec<String> = issues.iter().filter(|i| i.error).map(|i| i.text.clone()).collect();
                        let warns: Vec<String> = issues.iter().filter(|i| !i.error).map(|i| i.text.clone()).collect();
                        if !errs.is_empty() {
                            r.error = Some(errs.join(" · "));
                        } else if !warns.is_empty() {
                            r.ask = Some(Ask::Warnings(warns, cs2));
                        } else if cs2 {
                            r.ask = Some(Ask::CloseCs2);
                        } else {
                            return self.launch();
                        }
                    }
                }
            }
            RMsg::Confirm => match r.ask.take() {
                Some(Ask::Warnings(_, true)) => r.ask = Some(Ask::CloseCs2),
                Some(_) => return self.launch(),
                None => {}
            },
            RMsg::Cancel => r.ask = None,
            RMsg::Stop => {
                r.stop.store(true, Ordering::SeqCst);
                crate::overlay::kill();
                r.stage = t!("stopping...").into();
                job::cancel();
            }
            RMsg::Poll => {
                let evs: Vec<REv> = QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
                for e in evs {
                    match e {
                        REv::Stage(s) => r.stage = s,
                        REv::Started(Ok(())) => r.stage = String::new(),
                        REv::Started(Err(e)) | REv::Ev(Ev::Error(e)) => {
                            r.running = false;
                            r.end_steps(false);
                            r.stage.clear();
                            r.overlay = None;
                            r.error = Some(e);
                        }
                        REv::Ev(Ev::Progress(p)) => r.progress = p,
                        REv::Ev(Ev::Plan(p)) => {
                            if let Some(s) = &mut r.steps {
                                s.replan(p);
                            }
                        }
                        REv::Ev(Ev::Step(id, clip, part)) => {
                            if let Some(s) = &mut r.steps {
                                s.step(id, clip, part, self.now);
                            }
                        }
                        REv::Ev(Ev::Warning(w)) => r.warning = Some(w),
                        REv::Ev(Ev::Done(_)) => {
                            std::thread::spawn(|| {
                                clipforge_core::badges::note_render();
                                clipforge_core::badges::global_renders_hit();
                            });
                            r.running = false;
                            r.end_steps(true);
                            r.progress = 100.0;
                            r.stage.clear();
                            r.overlay = None;
                        }
                        REv::Ev(Ev::Overlay(o)) => r.overlay = o.map(|(s, _)| s),
                        REv::Ev(Ev::Toast(t)) => r.done = Some(t),
                        REv::Ev(Ev::Note(n)) => r.warning = Some(format!("{}: {}", n.title, n.sub)),
                        REv::Ev(Ev::Download(what, got, total)) => r.download = (got < total || total <= 0.0).then_some((what, got, total)),
                    }
                }
            }
            RMsg::Open(path) => reveal(&path),
            RMsg::Folder => {
                let _ = std::process::Command::new("explorer").arg(self.settings.paths.out.replace('/', "\\")).spawn();
            }
        }
        Task::none()
    }

    /// Prep and recording run on their own thread; everything after that arrives as events
    fn launch(&mut self) -> Task<Msg> {
        let Some(inp) = self.render_input() else { return Task::none() };
        self.launch_input(inp)
    }

    /// Starts a render of the given job (the setup wizard's test clip comes here too)
    pub(crate) fn launch_input(&mut self, inp: Input) -> Task<Msg> {
        self.mus.leave();
        let r = &mut self.rend;
        r.running = true;
        r.error = None;
        r.warning = None;
        r.done = None;
        r.ask = None;
        r.download = None;
        r.progress = 0.0;
        r.steps = Some(Steps::new(Plan::new(vec![], Parts::default()), std::time::Instant::now()));
        r.stage = t!("preparing...").into();
        r.stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut q) = QUEUE.lock() {
            q.clear();
        }
        let stop = r.stop.clone();
        std::thread::spawn(move || {
            let sink: Sink = Arc::new(|e| {
        // the hint over the game goes straight to its process, without waiting for the queue poll
                match &e {
                    Ev::Overlay(o) => crate::overlay::feed(o),
                    Ev::Done(_) | Ev::Error(_) => crate::overlay::kill(),
        // "Highlight ready" and render notes become a corner notification
                    Ev::Toast(t) => crate::toast::clips(t.hlae.clone(), t.clips.iter().filter(|c| !clipforge_core::gallery::is_phone(&c.name)).map(|c| (c.path.clone(), c.name.clone())).collect()),
                    Ev::Note(n) => crate::toast::note(&n.tag, &n.title, &n.sub, &n.action),
                    _ => {}
                }
                push(REv::Ev(e))
            });
            let res = job::start(inp, sink, &|s| push(REv::Stage(s)), &stop);
            if res.is_err() {
                crate::overlay::kill();
            }
            push(REv::Started(res));
        });
        Task::none()
    }

    pub(crate) fn render_sub(&self) -> Option<iced::Subscription<Msg>> {
        self.rend.running.then(|| iced::time::every(Duration::from_millis(200)).map(|_| Msg::Render(RMsg::Poll)))
    }

    fn rbtn<'a>(&self, id: u32, label: &'a str, accent: bool, msg: Msg) -> Element<'a, Msg> {
        let id = H::Rn(id);
        let h = self.hv(id);
        let c = if accent { col(ACC) } else { col(TEXT) };
        let b = container(text(label).font(UI_M).size(13.5).color(crate::mix(c, Color::WHITE, h * 0.5))).padding([8, 16]).style(move |_| container::Style {
            background: Some(Background::Color(white(0.03 + 0.04 * h))),
            border: Border { color: crate::mix(col(LINE_HI), ca(ACC, 0.7), h), width: 1.0, radius: 10.0.into() },
            ..Default::default()
        });
        mouse_area(b).on_press(msg).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into()
    }

    /// Lower part of the Render step: button, questions, recording progress, result
    pub(crate) fn render_controls(&self) -> Element<'_, Msg> {
        let r = &self.rend;
        let n = self.demo.picked_len();
        let paths_ok = {
            let p = &self.settings.paths;
            !p.hlae.is_empty() && !p.cs2.is_empty() && !p.out.is_empty()
        };
        let mut c = column![].spacing(14);
        let missing = Input::missing(&self.clip);
        if !missing.is_empty() {
            c = c.push(note(t!("Not supported yet and won't be in this recording: {list}.", list = missing.join(", ")), col(0xffc857)));
        }
        if !paths_ok {
            c = c.push(note(t!("Set the CS2 and HLAE paths and the highlights folder in Settings.").into(), col(0xff6b81)));
        }

        if r.running {
            if let Some(s) = &r.steps {
                let stop = self.rbtn(HV_STOP, t!("Stop"), false, Msg::Render(RMsg::Stop));
                c = c.push(crate::render_steps::frame(column![self.steps_head(s, stop), bar(s.percent() / 100.0), self.steps_list(s)].spacing(16)));
            }
        } else if let Some(ask) = &r.ask {
            let (t, yes) = match ask {
                Ask::Warnings(w, _) => (w.join("\n\n"), t!("Start anyway")),
            Ask::CloseCs2 => (t!("CS2 is already running (maybe left over from the last render). Close it and start rendering?").to_string(), t!("Close and start")),
            };
            c = c.push(
                container(column![
                    text(t!("System check")).font(UI_M).size(14).color(col(0xffc857)),
                    text(t).size(13).color(col(TEXT)),
                    row![space::horizontal(), self.rbtn(HV_NO, t!("Cancel"), false, Msg::Render(RMsg::Cancel)), self.rbtn(HV_YES, yes, true, Msg::Render(RMsg::Confirm))].spacing(8),
                ]
                .spacing(10))
                .padding(14)
                .style(|_| container::Style {
                    background: Some(Background::Color(ca(0xffc857, 0.05))),
                    border: Border { color: ca(0xffc857, 0.45), width: 1.0, radius: 12.0.into() },
                    ..Default::default()
                }),
            );
        } else {
        let label = if r.checking { t!("Checking the system...") } else { t!("Start render") };
            c = c.push(self.phone_switch());
            let mut size = format!("≈ {}", self.est_size());
            if self.clip.phone {
                size += &t!(" + {size} for the phone", size = self.est_phone());
            }
            let mut line = row![
            text(clipforge_core::i18n::plural(n as u64, "{n} clip", "{n} clips")).font(MONO).size(13).color(col(TEXT)),
                text(size).font(MONO).size(13).color(col(DIM)),
                space::horizontal(),
            ]
            .spacing(18)
            .align_y(iced::Alignment::Center);
        // after the render: where to see the result, same size as the main button
            if r.done.is_some() {
                line = line.push(
                    row![
                        self.ghost_btn(H::Rn(HV_FOLDER), t!("Open folder").into(), Msg::Render(RMsg::Folder)),
                        self.ghost_btn(H::Rn(HV_GALLERY), t!("To highlights").into(), Msg::Tab(crate::tab::HIGHLIGHTS)),
                    ]
                    .spacing(8),
                );
            }
            c = c.push(line.push(self.go_btn(H::Rn(HV_GO), label.into(), n > 0 && paths_ok && !r.checking, Msg::Render(RMsg::Start))));
        }
        if let Some(e) = &r.error {
            c = c.push(note(e.clone(), col(0xff6b81)));
        }
        if let Some(w) = &r.warning {
            c = c.push(note(w.clone(), col(0xffc857)));
        }
        if let Some(d) = &r.done {
            let mut list = column![text(t!("Done")).font(UI_M).size(15).color(col(0x5ee6a8))].spacing(8);
            for (i, cl) in d.clips.iter().enumerate() {
                list = list.push(
                    row![
                        text(cl.name.clone()).size(13.5).color(col(TEXT)).width(Length::Fill),
                        self.rbtn(HV_CLIP + i as u32, t!("Show"), false, Msg::Render(RMsg::Open(cl.path.clone()))),
                    ]
                    .spacing(10)
                    .align_y(iced::Alignment::Center),
                );
            }
            c = c.push(container(list).padding(14).style(|_| container::Style {
                background: Some(Background::Color(ca(0x5ee6a8, 0.04))),
                border: Border { color: ca(0x5ee6a8, 0.4), width: 1.0, radius: 12.0.into() },
                ..Default::default()
            }));
        }
        if let (false, Some(s)) = (r.running, &r.steps) {
            c = c.push(self.steps_over(s));
        }
        c.into()
    }
}

pub(crate) fn reveal(path: &str) {
    if let Err(e) = clipforge_core::gallery::reveal(path) {
        log::warn!("show in folder: {e}");
    }
}

fn note<'a>(t: String, c: Color) -> Element<'a, Msg> {
    container(text(t).size(13).color(c)).padding([8, 12]).width(Length::Fill).style(move |_| container::Style {
        background: Some(Background::Color(fade(c, 0.06))),
        border: Border { color: fade(c, 0.35), width: 1.0, radius: 10.0.into() },
        ..Default::default()
    })
    .into()
}

fn bar<'a>(p: f32) -> Element<'a, Msg> {
    let p = p.clamp(0.0, 1.0);
    container(row![
        container(space::horizontal()).width(Length::FillPortion((p * 1000.0) as u16 + 1)).height(6).style(|_| container::Style {
            background: Some(crate::grad(1.0)),
            border: Border { radius: 3.0.into(), ..Default::default() },
            ..Default::default()
        }),
        space::horizontal().width(Length::FillPortion(((1.0 - p) * 1000.0) as u16 + 1)),
    ])
    .height(6)
    .style(|_| container::Style {
        background: Some(Background::Color(col(LINE))),
        border: Border { radius: 3.0.into(), ..Default::default() },
        ..Default::default()
    })
    .into()
}
