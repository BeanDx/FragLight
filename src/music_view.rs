// Music on the Sound step: a track is found by name, its audio and synced lyrics come by themselves, and
// "Listen with kills" plays the finished video's sound without the game. The work is in clipforge_core::music,
// here are the search box, the panel of the picked track and the playback. The CS:GO tab uses the same card with a
// track of its own.
use crate::player::Sound;
use crate::studio::{slider_style, sub};
use crate::{ACC, DIM, LINE, LINE_HI, MONO, MONO_B, RED, TEAL, TEXT, UI_M, WARN};
use crate::{App, H, Msg, blocking, ca, col, fade, grad, mix, white};
use clipforge_core::job;
use clipforge_core::music::analysis::Analysis;
use clipforge_core::music::fit::{Fit, Placed};
use clipforge_core::music::load::{self, Ev, Preview};
use clipforge_core::music::lyrics::Found;
use clipforge_core::music::{Audio, Fail, From, Step, Track, catalog};
use clipforge_core::rec::render::Video;
use iced::futures::channel::mpsc;
use iced::widget::canvas::{self, Canvas, Frame, Geometry};
use iced::widget::{Space, column, container, mouse_area, row, slider, space, text, text_input};
use iced::{Background, Border, Element, Length, Point, Rectangle, Renderer, Size, Subscription, Task, Theme, mouse};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const STEP_SOUND: usize = 4;
const ROWS: usize = 6;

// hover ids: H::St(..)
const HV_FIND: u32 = 160;
const HV_YT: u32 = 161;
const HV_FILE: u32 = 162;
const HV_MORE: u32 = 163;
const HV_PLAY: u32 = 164;
const HV_LISTEN: u32 = 165;
const HV_CLEAR: u32 = 166;
const HV_RETRY: u32 = 167;
const HV_VIDEO: u32 = 170; // +i
const HV_ROW: u32 = 200; // +i

#[derive(Debug, Clone)]
pub enum MMsg {
    Query(String),
    /// the player has stopped typing (if nothing was typed since)
    Settled(u64),
    Submit,
    YouTube,
    Found(u64, Result<Vec<Track>, Fail>, bool),
    More,
    Pick(usize),
    PickFile,
    Dropped(PathBuf),
    File(Option<Result<Track, Fail>>),
    Clear,
    Retry,
    /// step of a YouTube search
    Busy(u64, Step),
    Ev(u64, Ev),
    /// the track itself, or the whole video with shots
    Play(bool),
    Space,
    Built(u64, Result<(Vec<Video>, Preview), String>),
    Video(usize),
    Seek(f32),
    Volume(u32),
    VolumeSet,
    Tick,
}

#[derive(Default)]
pub struct MusicUi {
    /// the card is the one of the CS:GO tab, otherwise of the Sound step
    csgo: bool,
    /// track that everything below was loaded for
    of: Option<Track>,
    query: String,
    /// number of the last search: older ones see that nobody waits for them
    seq: Arc<AtomicU64>,
    searching: bool,
    search_step: Option<Step>,
    /// what the list was found for, and whether on YouTube
    found: Option<(String, bool)>,
    list: Vec<Track>,
    all: bool,
    search_err: Option<Fail>,

    /// loading of the picked track
    run: u64,
    stop: Arc<AtomicBool>,
    loading: bool,
    step: Option<Step>,
    audio: Option<Audio>,
    err: Option<Fail>,
    lyrics: Option<Result<Found, Fail>>,
    pcm: Option<Arc<Vec<i16>>>,
    rhythm: Option<Arc<Analysis>>,

    /// true: the video with shots, false: just the track
    sound: Option<(bool, Sound)>,
    /// play as soon as it's ready: Some(with shots)
    want: Option<bool>,
    building: bool,
    build_err: Option<String>,
    videos: Vec<Video>,
    video: usize,
    preview: Option<Preview>,
}

pub fn is_audio(p: &Path) -> bool {
    p.extension().is_some_and(|e| ["mp3", "m4a", "aac", "flac", "wav", "ogg", "opus", "wma"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

impl MusicUi {
    /// The step was left: silence, and the samples (tens of MB) aren't kept
    pub fn leave(&mut self) {
        self.sound = None;
        self.want = None;
        self.pcm = None;
        self.preview = None;
    }

    fn reset(&mut self) {
        self.leave();
        self.stop.store(true, Ordering::Relaxed);
        self.stop = Arc::default();
        self.run += 1;
        self.loading = false;
        self.step = None;
        self.audio = None;
        self.err = None;
        self.lyrics = None;
        self.rhythm = None;
        self.build_err = None;
        self.video = 0;
    }

    fn playing(&self) -> bool {
        self.sound.as_ref().is_some_and(|s| s.1.playing())
    }
}

/// ffmpeg of the recorder; it's downloaded when a render hasn't done it yet
fn ffmpeg(hlae: &str, on: impl Fn(Step) + Send + Sync + 'static) -> Result<PathBuf, Fail> {
    if let Some(p) = clipforge_core::ffmpeg::find(hlae) {
        return Ok(p);
    }
    let sink: clipforge_core::rec::host::Sink = Arc::new(move |e| {
        if let clipforge_core::rec::host::Ev::Download(_, a, b) = e {
            on(Step::Tool(a, b));
        }
    });
    clipforge_core::rec::ffmpeg::ensure_ffmpeg(sink, hlae.to_string()).map(PathBuf::from).map_err(Fail::Other)
}

fn step_text(s: &Step) -> String {
    match s {
        Step::Pc => t!("looking on this PC...").into(),
        Step::Tool(a, b) if *b > 0.0 => t!("first time: downloading the YouTube tool, {a} of {b} MB", a = format!("{a:.0}"), b = format!("{b:.0}")),
        Step::Tool(..) => t!("checking the YouTube tool...").into(),
        Step::Search => t!("searching YouTube...").into(),
        // it holds the first byte back for as long as its ad would take
        Step::Audio(p) if *p <= 0.0 => t!("waiting for YouTube to give the audio...").into(),
        Step::Audio(p) => t!("downloading the audio: {p}%", p = format!("{:.0}", p * 100.0)),
    }
}

fn time(s: f64) -> String {
    let s = s.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

impl App {
    pub(crate) fn music_here(&self) -> bool {
        self.tab == crate::tab::CSGO || (self.tab == crate::tab::DEMO && self.wz_step() == STEP_SOUND)
    }

    /// The picked track of the place whose card is open
    fn mus_track(&self) -> Option<&Track> {
        if self.mus.csgo { self.cg.cfg.music.as_ref() } else { self.clip.music.as_ref() }
    }

    fn mus_set(&mut self, t: Option<Track>) {
        if self.mus.csgo { self.cg.cfg.music = t } else { self.clip.music = t }
        self.mus_save();
    }

    fn mus_vol(&self) -> f32 {
        if self.mus.csgo { self.cg.cfg.music_vol } else { self.clip.music_vol }
    }

    fn mus_save(&mut self) {
        if self.mus.csgo { crate::csgo_view::save_cfg(&self.cg.cfg) } else { self.save_clip(None) }
    }

    /// The clip will be another one: what "Listen with kills" plays is out of date
    pub(crate) fn music_stale(&mut self) {
        if self.mus.sound.as_ref().is_some_and(|s| s.0) {
            self.mus.sound = None;
        }
        self.mus.preview = None;
        self.mus.build_err = None;
    }

    /// The Sound step or the CS:GO tab has opened: the picked track gets ready
    pub(crate) fn music_enter(&mut self) -> Task<Msg> {
        // CLIPFORGE_MUSIC=<name> types it into the search (for testing)
        static AUTO: std::sync::Once = std::sync::Once::new();
        let mut auto = Task::none();
        if let Ok(q) = std::env::var("CLIPFORGE_MUSIC") {
            if self.music_here() {
                AUTO.call_once(|| auto = Task::done(Msg::Music(MMsg::Query(q))));
            }
        }
        if !self.music_here() {
            return auto;
        }
        self.mus.csgo = self.tab == crate::tab::CSGO;
        let other = self.mus.of.as_ref() != self.mus_track();
        if self.mus_track().is_some() && (other || (self.mus.pcm.is_none() && !self.mus.loading && self.mus.err.is_none())) {
            return Task::batch([auto, self.music_load()]);
        }
        auto
    }

    fn music_load(&mut self) -> Task<Msg> {
        let Some(track) = self.mus_track().cloned() else { return Task::none() };
        self.mus.reset();
        self.mus.of = Some(track.clone());
        self.mus.loading = true;
        let (run, stop, hlae) = (self.mus.run, self.mus.stop.clone(), self.settings.paths.hlae.clone());
        let (tx, rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            let t = tx.clone();
            let send = move |e: Ev| {
                let _ = t.unbounded_send(Msg::Music(MMsg::Ev(run, e)));
            };
            let tool = send.clone();
            match ffmpeg(&hlae, move |s| tool(Ev::Step(s))) {
                Ok(ff) => load::load(&track, &ff, &stop, &send),
                Err(e) => send(Ev::Audio(Err(e))),
            }
        });
        Task::run(rx, |m| m)
    }

    fn music_search(&mut self, youtube: bool) -> Task<Msg> {
        let q = self.mus.query.trim().to_string();
        let seq = self.mus.seq.fetch_add(1, Ordering::SeqCst) + 1;
        if q.chars().count() < 2 {
            self.mus.searching = false;
            return Task::none();
        }
        self.mus.searching = true;
        self.mus.search_step = None;
        self.mus.search_err = None;
        let now = self.mus.seq.clone();
        let (tx, rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            let send = |m: MMsg| {
                let _ = tx.unbounded_send(Msg::Music(m));
            };
            let alive = || now.load(Ordering::SeqCst) == seq;
            let mut known = None;
            if !youtube {
                let r = catalog::search(&q, &alive);
                match &r {
                    Ok(l) if l.is_empty() => {}
                    Err(Fail::Refused | Fail::Other(_)) => {}
                    _ => known = Some(r),
                }
            }
            if let Some(r) = known {
                return send(MMsg::Found(seq, r, false));
            }
            // the catalog doesn't know it (or is down): straight to YouTube
            let stop = AtomicBool::new(false);
            let done = AtomicBool::new(false);
            let r = std::thread::scope(|sc| {
                sc.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        stop.store(!alive(), Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(50));
                    }
                });
                let r = load::search_youtube(&q, &|s| send(MMsg::Busy(seq, s)), &stop);
                done.store(true, Ordering::Relaxed);
                r
            });
            send(MMsg::Found(seq, r, true));
        });
        Task::run(rx, |m| m)
    }

    fn music_pick(&mut self, t: Track) -> Task<Msg> {
        self.mus_set(Some(t));
        self.music_load()
    }

    /// The card as it is with a track that is ready
    #[cfg(test)]
    pub(crate) fn mus_test(&mut self) {
        self.mus.csgo = self.tab == crate::tab::CSGO;
        self.mus.of = self.mus_track().cloned();
        self.mus.audio = Some(Audio { path: PathBuf::new(), secs: 180.0, from: From::Pc, name: String::new() });
        let curve = (0..1800).map(|i| -14.0 + 8.0 * (i as f32 * 0.05).sin()).collect();
        self.mus.rhythm = Some(Arc::new(Analysis { secs: 180.0, bpm: 120.0, confidence: 0.9, loudness: -12.0, curve, ..Default::default() }));
    }

    /// Puts together the sound of the video
    fn music_build(&mut self) -> Task<Msg> {
        let (Some(pcm), Some(a)) = (self.mus.pcm.clone(), self.mus.rhythm.clone()) else { return Task::none() };
        if self.mus.csgo {
            return self.music_build_csgo(pcm, a);
        }
        let Some(inp) = self.render_input() else { return Task::none() };
        self.mus.building = true;
        self.mus.build_err = None;
        let (run, n, vol, hlae) = (self.mus.run, self.mus.video, self.clip.music_vol, self.settings.paths.hlae.clone());
        let work = move || {
            let videos = job::videos(&inp)?;
            let v = videos.get(n).or(videos.first()).ok_or_else(|| t!("no clips selected").to_string())?;
            let ff = clipforge_core::ffmpeg::find(&hlae).unwrap_or_default();
            let p = load::preview(&ff, &pcm, &a, v, vol);
            Ok((videos, p))
        };
        Task::perform(blocking(work), move |r| Msg::Music(MMsg::Built(run, r)))
    }

    /// The same for the picked moment of the CS:GO tab
    fn music_build_csgo(&mut self, pcm: Arc<Vec<i16>>, a: Arc<Analysis>) -> Task<Msg> {
        let Some((moments, turns)) = self.cg_picked() else { return Task::none() };
        self.mus.building = true;
        self.mus.build_err = None;
        let (run, cfg) = (self.mus.run, self.cg.cfg.clone());
        let work = move || {
            let (sound, b) = clipforge_core::csgo::preview(&moments, &turns, &cfg, &pcm, &a)?;
            let kills = b.hits.iter().enumerate().filter(|(_, h)| h.kill).map(|(i, h)| Placed {
                was: h.at,
                at: h.at,
                beat: b.offset + h.at - h.off.unwrap_or(0.0),
                off: h.off.unwrap_or(0.0),
                div: h.off.is_some() as u8,
                drop: b.drop == Some(i),
            });
            let fit = Fit { offset: b.offset, secs: b.secs, kills: kills.collect(), ..Default::default() };
            Ok((Vec::new(), Preview { pcm: Arc::new(sound), fit }))
        };
        Task::perform(blocking(work), move |r| Msg::Music(MMsg::Built(run, r)))
    }

    fn music_play(&mut self, shots: bool) -> Task<Msg> {
        let m = &mut self.mus;
        // the same button pauses and goes on
        if let Some((s, sound)) = &m.sound {
            if *s == shots {
                sound.play(!sound.playing());
                return Task::none();
            }
        }
        m.sound = None;
        if m.pcm.is_none() || (shots && m.rhythm.is_none()) {
            m.want = Some(shots);
            // the samples were dropped when the step was left
            return if m.loading { Task::none() } else { let t = self.music_load(); self.mus.want = Some(shots); t };
        }
        if shots {
            return self.music_build();
        }
        m.sound = m.pcm.clone().and_then(|p| Sound::new(p, 0.0)).map(|s| (false, s));
        Task::none()
    }

    pub(crate) fn music_update(&mut self, msg: MMsg) -> Task<Msg> {
        let here = self.music_here();
        let m = &mut self.mus;
        match msg {
            MMsg::Tick => self.now = Instant::now(),
            MMsg::Query(q) => {
                m.query = q;
                let seq = m.seq.fetch_add(1, Ordering::SeqCst) + 1;
                m.searching = false;
                m.search_err = None;
                if m.query.trim().is_empty() {
                    m.list.clear();
                    m.found = None;
                    return Task::none();
                }
                return Task::perform(blocking(|| std::thread::sleep(Duration::from_millis(550))), move |_| Msg::Music(MMsg::Settled(seq)));
            }
            MMsg::Settled(seq) => {
                if m.seq.load(Ordering::SeqCst) == seq {
                    return self.music_search(false);
                }
            }
            MMsg::Submit => return self.music_search(false),
            MMsg::YouTube => return self.music_search(true),
            MMsg::Busy(seq, s) => {
                if m.seq.load(Ordering::SeqCst) == seq {
                    m.search_step = Some(s);
                }
            }
            MMsg::Found(seq, r, yt) => {
                if m.seq.load(Ordering::SeqCst) != seq {
                    return Task::none();
                }
                m.searching = false;
                m.search_step = None;
                m.all = false;
                m.found = Some((m.query.trim().to_string(), yt));
                match r {
                    Ok(l) => m.list = l,
                    Err(Fail::Stopped) => {}
                    Err(e) => {
                        m.list.clear();
                        m.search_err = Some(e);
                    }
                }
                // CLIPFORGE_MUSIC_PICK=1 takes the first one, =listen also plays the video (for testing)
                if let Ok(v) = std::env::var("CLIPFORGE_MUSIC_PICK") {
                    if self.mus_track().is_none() && !self.mus.list.is_empty() {
                        let t = self.music_update(MMsg::Pick(0));
                        self.mus.want = (v == "listen").then_some(true);
                        return t;
                    }
                }
            }
            MMsg::More => m.all = true,
            MMsg::Pick(i) => {
                if let Some(t) = m.list.get(i).cloned() {
                    return self.music_pick(t);
                }
            }
            MMsg::PickFile => {
                let hlae = self.settings.paths.hlae.clone();
                return Task::perform(
                    blocking(move || {
                        let p = rfd::FileDialog::new().add_filter(t!("Music"), &["mp3", "m4a", "aac", "flac", "wav", "ogg", "opus", "wma"]).pick_file()?;
                        Some(ffmpeg(&hlae, |_| {}).and_then(|ff| load::from_file(&ff, p)))
                    }),
                    |r| Msg::Music(MMsg::File(r)),
                );
            }
            MMsg::Dropped(p) => {
                if here {
                    let hlae = self.settings.paths.hlae.clone();
                    self.arc.drop_over = false;
                    return Task::perform(blocking(move || Some(ffmpeg(&hlae, |_| {}).and_then(|ff| load::from_file(&ff, p)))), |r| Msg::Music(MMsg::File(r)));
                }
                self.arc.drop_over = false;
            }
            MMsg::File(None) => {}
            MMsg::File(Some(Ok(t))) => return self.music_pick(t),
            MMsg::File(Some(Err(e))) => m.search_err = Some(e),
            MMsg::Clear => {
                m.reset();
                m.of = None;
                self.mus_set(None);
            }
            MMsg::Retry => return self.music_load(),
            MMsg::Ev(run, e) => {
                if run != m.run {
                    return Task::none();
                }
                match e {
                    Ev::Step(s) => m.step = Some(s),
                    Ev::Audio(Ok(a)) => {
                        m.audio = Some(a);
                        m.step = None;
                    }
                    Ev::Audio(Err(e)) | Ev::Pcm(Err(e)) => {
                        m.err = Some(e);
                        m.step = None;
                        m.loading = false;
                    }
                    Ev::Lyrics(l) => m.lyrics = Some(l),
                    Ev::Pcm(Ok(p)) => {
                        if !here {
                            m.loading = false;
                            return Task::none();
                        }
                        m.pcm = Some(p);
                        if m.want == Some(false) {
                            m.want = None;
                            return self.music_play(false);
                        }
                    }
                    Ev::Rhythm(a) => {
                        m.rhythm = Some(a);
                        m.loading = false;
                        if m.want == Some(true) && here {
                            m.want = None;
                            return self.music_play(true);
                        }
                    }
                }
            }
            MMsg::Play(shots) => return self.music_play(shots),
            MMsg::Space => {
                if self.mus_track().is_some() {
                    let shots = self.mus.sound.as_ref().map_or(self.mus_kills(), |s| s.0);
                    return self.music_play(shots);
                }
            }
            MMsg::Built(run, r) => {
                m.building = false;
                if run != m.run || !here {
                    return Task::none();
                }
                match r {
                    Ok((videos, p)) => {
                        m.videos = videos;
                        m.sound = Sound::new(p.pcm.clone(), 0.0).map(|s| (true, s));
                        if m.sound.is_none() {
                            m.build_err = Some(t!("no sound device").into());
                        }
                        m.preview = Some(p);
                    }
                    Err(e) => m.build_err = Some(e),
                }
            }
            MMsg::Video(i) => {
                m.video = i;
                m.sound = None;
                m.preview = None;
                return self.music_play(true);
            }
            MMsg::Seek(f) => {
                if let Some((_, s)) = &m.sound {
                    s.seek(f as f64 * s.secs());
                }
            }
            MMsg::Volume(v) => {
                let vol = if m.csgo { &mut self.cg.cfg.music_vol } else { &mut self.clip.music_vol };
                *vol = v as f32 / 100.0;
            }
            MMsg::VolumeSet => {
                self.mus_save();
                // the new balance is heard at once, from the same place
                if let Some((true, s)) = &self.mus.sound {
                    if s.playing() {
                        return self.music_build();
                    }
                    self.mus.sound = None;
                }
            }
        }
        Task::none()
    }

    /// There are kills to listen with
    fn mus_kills(&self) -> bool {
        !self.mus.csgo || self.cg_picked().is_some()
    }

    pub(crate) fn music_sub(&self) -> Option<Subscription<Msg>> {
        (self.music_here() && self.mus.playing()).then(|| iced::time::every(Duration::from_millis(100)).map(|_| Msg::Music(MMsg::Tick)))
    }

    // ---------- view ----------

    fn mus_link<'a>(&self, id: u32, label: String, msg: MMsg) -> Element<'a, Msg> {
        let id = H::St(id);
        let h = self.hv(id);
        mouse_area(container(text(label).font(MONO).size(12).color(fade(col(ACC), 0.7 + 0.3 * h))).padding([4, 2]))
            .on_press(Msg::Music(msg))
            .on_enter(Msg::Hover(id, true))
            .on_exit(Msg::Hover(id, false))
            .interaction(mouse::Interaction::Pointer)
            .into()
    }

    fn mus_row<'a>(&self, i: usize, t: &'a Track) -> Element<'a, Msg> {
        let on = self.mus_track() == Some(t);
        let id = H::St(HV_ROW + i as u32);
        let (h, sl) = (if on { 0.0 } else { self.hv(id) }, self.sel(id, on));
        let mut line = row![
            column![
                text(t.title.as_str()).font(UI_M).size(14).color(mix(col(TEXT), iced::Color::WHITE, h.max(sl))).wrapping(text::Wrapping::None),
                text(t.artist.as_str()).size(12.5).color(col(DIM)).wrapping(text::Wrapping::None),
            ]
            .spacing(2)
            .width(Length::Fill)
            .clip(true),
        ]
        .spacing(12)
        .align_y(iced::Alignment::Center);
        if t.synced {
            line = line.push(tag(t!("lyrics").into(), TEAL));
        }
        if t.youtube.is_some() {
            line = line.push(tag("YouTube".into(), DIM));
        }
        line = line.push(text(if t.secs > 0.0 { time(t.secs) } else { String::new() }).font(MONO).size(12).color(col(DIM)));
        let b = container(line).padding([8, 12]).width(Length::Fill).style(move |_| container::Style {
            background: Some(Background::Color(mix(white(0.015 + 0.035 * h), ca(ACC, 0.1), sl))),
            border: Border { color: mix(mix(col(LINE), col(LINE_HI), h), ca(ACC, 0.6), sl), width: 1.0, radius: 10.0.into() },
            ..Default::default()
        });
        mouse_area(b).on_press(Msg::Music(MMsg::Pick(i))).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into()
    }

    /// Music card of the Sound step and of the CS:GO tab
    pub(crate) fn music_card(&self) -> Element<'_, Msg> {
        let m = &self.mus;
        let input = text_input(t!("track name or artist"), &m.query)
            .on_input(|q| Msg::Music(MMsg::Query(q)))
            .on_submit(Msg::Music(MMsg::Submit))
            .size(14.5)
            .padding([11, 14])
            .style(crate::studio::field_style);
        let find = self.go_btn(H::St(HV_FIND), t!("Find").into(), m.query.trim().chars().count() > 1, Msg::Music(MMsg::Submit));
        let what = if m.csgo { t!("Any song by its name. The kills and the switches land on its beats, the game isn't sped up for that.") } else { t!("Any song by its name: the audio and synced lyrics come by themselves.") };
        let mut body = column![].spacing(12);
        if let Some(t) = self.mus_track() {
            body = body.push(self.mus_panel(t));
        }
        body = body.push(column![sub(t!("find a track"), what), row![input, find].spacing(10).align_y(iced::Alignment::Center)].spacing(10));

        if m.searching {
            let s = m.search_step.as_ref().map_or(t!("searching...").to_string(), step_text);
            body = body.push(text(s).font(MONO).size(12.5).color(col(DIM)));
        } else if let Some(e) = &m.search_err {
            body = body.push(text(e.text()).size(13).color(col(WARN)));
        } else if let Some((q, _)) = m.found.as_ref().filter(|_| m.list.is_empty()) {
            body = body.push(text(t!("Nothing found for \"{q}\"", q)).size(13).color(col(DIM)));
        }
        if !m.list.is_empty() {
            let n = if m.all { m.list.len() } else { ROWS.min(m.list.len()) };
            let a = if m.searching { 0.5 } else { 1.0 };
            let rows = column(m.list[..n].iter().enumerate().map(|(i, t)| self.mus_row(i, t))).spacing(6);
            body = body.push(container(rows).style(move |_| container::Style { text_color: Some(fade(col(TEXT), a)), ..Default::default() }));
        }
        let mut links = row![].spacing(18);
        if !m.all && m.list.len() > ROWS {
            links = links.push(self.mus_link(HV_MORE, t!("{n} more", n = m.list.len() - ROWS), MMsg::More));
        }
        if m.found.as_ref().is_some_and(|f| !f.1) && !m.searching {
            links = links.push(self.mus_link(HV_YT, t!("Not here? Search YouTube").into(), MMsg::YouTube));
        }
        links = links.push(self.mus_link(HV_FILE, t!("Use my own file").into(), MMsg::PickFile));
        body = body.push(links);
        let meta = self.mus_track().map_or(t!("no track").to_string(), |t| t.title.clone());
        self.card(t!("Music"), meta, body, Length::Fill)
    }

    /// The picked track: what's known about it, playback, lyrics
    fn mus_panel<'a>(&'a self, t: &'a Track) -> Element<'a, Msg> {
        let m = &self.mus;
        let mut facts = row![].spacing(8).align_y(iced::Alignment::Center);
        if let Some(a) = &m.audio {
            facts = facts.push(tag(match a.from { From::Pc => t!("from this PC").into(), From::YouTube => "YouTube".into() }, DIM));
            facts = facts.push(text(time(a.secs)).font(MONO).size(12).color(col(DIM)));
        }
        if let Some(r) = m.rhythm.as_ref().filter(|r| r.bpm > 0.0 && r.confidence > 0.3) {
            facts = facts.push(text(format!("{:.0} BPM", r.bpm)).font(MONO).size(12).color(col(DIM)));
        }
        let head = row![
            column![
                text(t.title.as_str()).font(UI_M).size(17).color(iced::Color::WHITE).wrapping(text::Wrapping::None),
                text(t.artist.as_str()).size(13).color(col(DIM)).wrapping(text::Wrapping::None),
            ]
            .spacing(3)
            .width(Length::Fill)
            .clip(true),
            facts,
            self.mus_link(HV_CLEAR, t!("remove").into(), MMsg::Clear),
        ]
        .spacing(14)
        .align_y(iced::Alignment::Center);
        let mut c = column![head].spacing(14);

        if let Some(e) = &m.err {
            c = c.push(row![text(e.text()).size(13).color(col(RED)).width(Length::Fill), self.ghost_btn(H::St(HV_RETRY), t!("Try again").into(), Msg::Music(MMsg::Retry))].spacing(12).align_y(iced::Alignment::Center));
        } else if m.audio.is_none() {
            let s = m.step.as_ref().map_or(t!("getting the track...").to_string(), step_text);
            let p = match &m.step {
                Some(Step::Audio(p)) => *p,
                Some(Step::Tool(a, b)) if *b > 0.0 => (a / b) as f32,
                _ => 0.0,
            };
            c = c.push(column![text(s).font(MONO).size(12.5).color(col(DIM)), bar(p)].spacing(8));
        } else {
            let label = |shots: bool| {
                let on = m.sound.as_ref().is_some_and(|s| s.0 == shots && s.1.playing());
                match (on, shots) {
                    (true, _) => t!("Pause").to_string(),
                    (_, true) if m.building || m.want == Some(true) => t!("fitting to the beat...").into(),
                    (_, true) => t!("▶ Listen with kills").into(),
                    (_, false) => t!("▶ Track").into(),
                }
            };
            let vol = (self.mus_vol() * 100.0).round() as u32;
            c = c.push(
                row![
                    self.go_btn(H::St(HV_LISTEN), label(true), self.mus_kills(), Msg::Music(MMsg::Play(true))),
                    self.ghost_btn(H::St(HV_PLAY), label(false), Msg::Music(MMsg::Play(false))),
                    space::horizontal(),
                    text(t!("music next to the shots")).size(12.5).color(col(DIM)),
                    container(slider(10..=100, vol, |v| Msg::Music(MMsg::Volume(v))).on_release(Msg::Music(MMsg::VolumeSet)).step(5u32).height(20).style(slider_style)).width(150),
                    text(format!("{vol}%")).font(MONO_B).size(12).color(col(ACC)).width(40),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center),
            );
            if m.videos.len() > 1 {
                let pills = m.videos.iter().enumerate().map(|(i, v)| {
                    let r = crate::studio::leak(v.rounds.iter().map(|r| format!("R{r}")).collect::<Vec<_>>().join(" "));
                    self.pill(H::St(HV_VIDEO + i as u32), r, i == m.video, Msg::Music(MMsg::Video(i)))
                });
                c = c.push(row(pills).spacing(8).wrap());
            }
            c = c.push(self.mus_strip());
            if let Some(e) = &m.build_err {
                c = c.push(text(e.as_str()).size(13).color(col(RED)));
            }
            // the clips of the CS:GO tab have no lyrics
            if !m.csgo {
                c = c.push(self.mus_lyrics());
            }
        }
        container(c)
            .padding([16, 18])
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(ca(ACC, 0.045))),
                border: Border { color: ca(ACC, 0.3), width: 1.0, radius: 12.0.into() },
                ..Default::default()
            })
            .into()
    }

    /// Loudness of what's playing with the beats and kills on it, and how well they met
    fn mus_strip(&self) -> Element<'_, Msg> {
        let m = &self.mus;
        let shots = m.sound.as_ref().map_or(m.preview.is_some(), |s| s.0) && m.preview.is_some();
        let fit = m.preview.as_ref().filter(|_| shots).map(|p| &p.fit);
        let secs = fit.map(|f| f.secs).or(m.audio.as_ref().map(|a| a.secs)).unwrap_or(0.0);
        let pos = m.sound.as_ref().map_or(0.0, |s| s.1.pos());
        let strip = Strip {
            secs,
            from: fit.map_or(0.0, |f| f.offset),
            pos,
            rhythm: m.rhythm.clone(),
            beats: shots,
            kills: fit.map(|f| f.kills.iter().map(|k| (k.at, k.drop)).collect()).unwrap_or_default(),
        };
        let mut info = row![text(format!("{} / {}", time(pos), time(secs))).font(MONO).size(11.5).color(col(DIM)), space::horizontal()];
        if let Some(f) = fit.filter(|f| !f.kills.is_empty()) {
            let hit = f.kills.iter().filter(|k| k.div > 0 && k.off.abs() <= 0.03).count();
            let mut s = t!("{a} of {b} kills in the rhythm", a = hit, b = f.kills.len());
            if f.kills.iter().any(|k| k.drop) {
                s = format!("{s} · {}", t!("the best one on the drop"));
            }
            info = info.push(text(s).font(MONO).size(11.5).color(col(TEAL)));
        }
        column![Canvas::new(strip).width(Length::Fill).height(46), info].spacing(6).into()
    }

    fn mus_lyrics(&self) -> Element<'_, Msg> {
        let m = &self.mus;
        let dim = |s: String| -> Element<'_, Msg> { text(s).size(13).color(col(DIM)).into() };
        let l = match &m.lyrics {
            None => return dim(t!("looking for synced lyrics...").into()),
            Some(Ok(Found::Yes(l))) => l,
            Some(Ok(Found::Other(d))) => {
                let mine = m.audio.as_ref().map_or(0.0, |a| a.secs);
                return dim(t!("The lyrics are timed for another version of the song ({a}, and this one is {b}), so they would drift and are left out.", a = time(*d), b = time(mine)));
            }
            Some(Ok(Found::No)) => return dim(t!("No synced lyrics for this track.").into()),
            Some(Err(_)) => return dim(t!("Couldn't ask for the lyrics, they will be looked up next time.").into()),
        };
        // second of the track that is heard now
        let t = match (&m.sound, &m.preview) {
            (Some((true, s)), Some(p)) => p.fit.offset + s.pos(),
            (Some((false, s)), _) => s.pos(),
            _ => 0.0,
        };
        let cur = l.at(t);
        let line = |i: Option<usize>| i.and_then(|i| l.lines.get(i)).map_or("", |l| if l.text.is_empty() { "♪" } else { l.text.as_str() });
        column![
            text(line(cur.and_then(|c| c.checked_sub(1)))).size(13).color(fade(col(DIM), 0.6)),
            text(if cur.is_none() { "♪" } else { line(cur) }).font(UI_M).size(19).color(iced::Color::WHITE),
            text(line(Some(cur.map_or(0, |c| c + 1)))).size(13).color(col(DIM)),
        ]
        .spacing(5)
        .width(Length::Fill)
        .align_x(iced::Alignment::Center)
        .into()
    }
}

fn tag<'a>(s: String, c: u32) -> Element<'a, Msg> {
    container(text(s).font(MONO).size(10.5).color(col(c)))
        .padding([2, 7])
        .style(move |_| container::Style { background: Some(Background::Color(ca(c, 0.1))), border: Border { color: ca(c, 0.35), width: 1.0, radius: 6.0.into() }, ..Default::default() })
        .into()
}

fn bar<'a>(p: f32) -> Element<'a, Msg> {
    let p = p.clamp(0.0, 1.0);
    container(row![
        container(Space::new()).width(Length::FillPortion((p * 1000.0) as u16 + 1)).height(4).style(|_| container::Style { background: Some(grad(1.0)), border: Border { radius: 2.0.into(), ..Default::default() }, ..Default::default() }),
        Space::new().width(Length::FillPortion(((1.0 - p) * 1000.0) as u16 + 1)),
    ])
    .style(|_| container::Style { background: Some(Background::Color(col(LINE))), border: Border { radius: 2.0.into(), ..Default::default() }, ..Default::default() })
    .into()
}

struct Strip {
    secs: f64,
    /// second of the track at the left edge
    from: f64,
    pos: f64,
    rhythm: Option<Arc<Analysis>>,
    beats: bool,
    /// second, on the drop
    kills: Vec<(f64, bool)>,
}

impl canvas::Program<Msg> for Strip {
    type State = bool;

    fn update(&self, held: &mut bool, e: &canvas::Event, b: Rectangle, cur: mouse::Cursor) -> Option<canvas::Action<Msg>> {
        let seek = |p: Point| Some(canvas::Action::publish(Msg::Music(MMsg::Seek(((p.x - b.x) / b.width).clamp(0.0, 1.0)))).and_capture());
        match e {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if cur.is_over(b) => {
                *held = true;
                seek(cur.position()?)
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                *held = false;
                None
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { position }) if *held => seek(*position),
            _ => None,
        }
    }

    fn mouse_interaction(&self, _: &bool, b: Rectangle, cur: mouse::Cursor) -> mouse::Interaction {
        if cur.is_over(b) { mouse::Interaction::Pointer } else { mouse::Interaction::default() }
    }

    fn draw(&self, _: &bool, r: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(r, b.size());
        let (w, h) = (b.width, b.height);
        if self.secs <= 0.0 {
            return vec![f.into_geometry()];
        }
        let x = |t: f64| (t / self.secs) as f32 * w;
        let play = x(self.pos);
        let n = (w / 4.0) as usize;
        for i in 0..n {
            let px = i as f32 * 4.0;
            let t = self.from + (px / w) as f64 * self.secs;
            // loudness in dB against the track's own: the quietest visible one is 24 dB lower
            let v = self.rhythm.as_ref().map_or(0.0, |a| {
                let db = if t < 0.0 { f32::NEG_INFINITY } else { a.curve.get((t * 10.0) as usize).copied().unwrap_or(f32::NEG_INFINITY) };
                ((db - a.loudness + 24.0) / 30.0).clamp(0.0, 1.0)
            });
            let bh = 2.0 + v * v * (h - 14.0);
            let c = if px < play { ca(ACC, 0.9) } else { white(0.16) };
            f.fill_rectangle(Point::new(px, (h - bh) * 0.5), Size::new(2.5, bh), c);
        }
        if let Some(a) = self.rhythm.as_ref().filter(|_| self.beats) {
            for &i in &a.bars {
                if let Some(t) = a.beats.get(i).map(|t| t - self.from).filter(|t| *t >= 0.0 && *t <= self.secs) {
                    f.fill_rectangle(Point::new(x(t), h - 4.0), Size::new(1.0, 4.0), ca(DIM, 0.8));
                }
            }
        }
        for &(t, drop) in &self.kills {
            let c = if drop { col(WARN) } else { col(TEAL) };
            f.fill_rectangle(Point::new(x(t) - 1.0, 0.0), Size::new(2.0, h), fade(c, 0.75));
            f.fill(&canvas::Path::circle(Point::new(x(t), 4.0), if drop { 4.0 } else { 3.0 }), c);
        }
        f.fill_rectangle(Point::new(play - 0.5, 0.0), Size::new(1.5, h), white(0.9));
        vec![f.into_geometry()]
    }
}
