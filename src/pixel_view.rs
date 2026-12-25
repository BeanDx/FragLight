// Pixel world card on the Effects step: what the mode does is shown on a real moment recorded twice,
// with the mode and without, with a divider that follows the mouse. Frames and sounds of the preview are
// in res/pixel/preview: <scene>.mjpg is JPEG frames in a row, the plain picture above the pixel one.
use crate::{ACC, DIM, H, INK_DARK, LINE_HI, MONO, MONO_B, Msg, TEXT};
use crate::{App, blocking, ca, col, fade, grad, mix, white};
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::image::Handle;
use iced::widget::{Space, column, container, mouse_area, row, space, stack, text};
use iced::{Background, Border, Color, Element, Length, Point, Rectangle, Renderer, Size, Subscription, Task, Theme, mouse};
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SCENES: [(&str, &str); 3] = [("rifle", "Rifle"), ("pistol", "Pistol"), ("sword", "Sword")];
const FPS: f32 = 15.0;
const TICK: Duration = Duration::from_millis(33);
pub(crate) const RADIUS: f32 = 14.0;
/// sounds of the preview and the music tracks
const RATE: u32 = 32_000;
/// loudness of the preview next to the rest of the system
const VOLUME: f32 = 0.7;

// hover ids: H::St(..)
const HV_SCENE: u32 = 120; // +i
const HV_TRACK: u32 = 130; // +i
const HV_SOUND: u32 = 140;
const HV_GAME: u32 = 141;
// switches: H::Switch(..)
const SW_ON: u8 = 60;
const SW_PART: u8 = 61; // +i

pub struct Scene {
    data: Vec<u8>,
    frames: Vec<Range<usize>>,
    plain: Vec<i16>,
    pixel: Vec<i16>,
}

impl std::fmt::Debug for Scene {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Scene({} frames)", self.frames.len())
    }
}

impl Scene {
    fn secs(&self) -> f32 {
        self.frames.len() as f32 / FPS
    }
}

#[derive(Debug, Clone)]
pub enum PxMsg {
    Tick(Instant),
    /// None: the files aren't there, the card works without a preview.
    /// true: the player has Terraria, the sounds are taken from it
    Loaded(Option<Arc<Vec<Scene>>>, bool),
    /// ask for the folder with Terraria
    FindGame,
    /// None: the window was closed, false: no sounds of the game in that folder
    Game(Option<bool>),
    Shot(usize, usize, Option<(Handle, Handle)>),
    /// the divider follows the cursor: 0..1 of the width
    Move(f32),
    Leave,
    Scene(usize),
    Sound,
    On(bool),
    Part(u8, bool),
    Track(u32),
}

#[derive(Default)]
pub struct PxUi {
    scenes: Option<Arc<Vec<Scene>>>,
    asked: bool,
    missing: bool,
    scene: usize,
    from: Option<Instant>,
    last: Option<Instant>,
    /// scene, frame, the plain picture and the pixel one
    shot: Option<(usize, usize, Handle, Handle)>,
    decoding: bool,
    /// the cursor is over the preview and holds the divider
    held: bool,
    /// where the divider is, 0..1
    split: f32,
    /// seconds the preview has been running, for the idle sway
    clock: f32,
    sound: bool,
    /// sounds and music come from the player's Terraria
    real: bool,
    /// the search for Terraria is over
    looked: bool,
    /// the folder the player has shown isn't the game's
    wrong: bool,
    /// the track last played: its number and samples
    track: Option<(u32, Vec<i16>)>,
    /// the music goes on from scene to scene
    music_from: Option<Instant>,
}

/// JPEG frames in a row: FF D8 … FF D9. Inside a frame FF is always followed by 00 or a restart marker
pub(crate) fn split_frames(b: &[u8]) -> Vec<Range<usize>> {
    let (mut out, mut start, mut i) = (Vec::new(), 0, 0);
    while i + 1 < b.len() {
        match (b[i], b[i + 1]) {
            (0xff, 0xd8) => start = i,
            (0xff, 0xd9) => {
                out.push(start..i + 2);
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Sounds in the preview: sample they start at (exact, or they can't be taken out), name, pitch, volume. The recording has them upside down, hence the minus
type Hits = &'static [(usize, &'static str, f32, f32)];
const RIFLE_HITS: Hits = &[
    (22915, "ak2", 1.0, -0.59), (26258, "ak3", 1.0, -0.56), (26259, "kill1", 1.0, -0.55), (29974, "ak1", 1.0, -0.55),
    (32574, "ak3", 1.0, -0.55), (36289, "ak2", 1.0, -0.55), (58581, "ak3", 1.0, -0.55), (61924, "ak2", 1.0, -0.40),
    (62295, "hurt2", 1.0, -0.44), (65268, "ak2", 1.0, -0.58), (68240, "ak1", 1.0, -0.43), (70840, "hurt3", 1.0, -0.47),
    (71584, "ak2", 1.0, -0.51), (74556, "ak3", 1.0, -0.56), (75299, "kill1", 1.0, -0.59), (77900, "ak1", 1.0, -0.57),
    (81243, "ak3", 1.0, -0.57), (84215, "ak2", 1.0, -0.57),
];
const PISTOL_HITS: Hits = &[
    (15112, "hurt2", 1.0, -0.52), (16969, "hurt3", 1.0, -0.43), (21428, "hurt1", 1.0, -0.40), (21801, "dg2", 0.998, -0.36),
    (24773, "kill1", 1.0, -0.53), (29231, "dg1", 1.016, -0.46),
];
const SWORD_HITS: Hits = &[
    (2797, "step_s", 1.0, -0.21), (12885, "step_s", 1.0, -0.36), (19199, "swing_s", 1.0, -0.46), (22547, "step_s", 1.0, -0.31),
    (32575, "step_s", 1.0, -0.36), (34802, "swing_s", 1.0, -0.46), (47062, "swing_s", 1.0, -0.46), (60437, "swing_s", 1.0, -0.47),
];

/// The preview was recorded with the app's own sounds: takes them out and puts the ones from dir in their place
fn swap_sounds(game: &mut [i16], hits: Hits, own: &std::path::Path, dir: &std::path::Path) {
    for (at, name, pitch, vol) in hits {
        let read = |d: &std::path::Path| std::fs::read(d.join(format!("{name}.wav"))).ok().map(|b| at_rate(&wav_samples(&b), 1, wav_rate(&b) as f32 * pitch));
        let (Some(old), Some(new)) = (read(own), read(dir)) else { continue };
        for i in 0..old.len().max(new.len()) {
            let v = (new.get(i).copied().unwrap_or(0) as f32 - old.get(i).copied().unwrap_or(0) as f32) * vol;
            for s in game.iter_mut().skip((at + i) * 2).take(2) {
                *s = (*s as f32 + v).clamp(-32768.0, 32767.0) as i16;
            }
        }
    }
}

fn wav_rate(b: &[u8]) -> u32 {
    b.get(24..28).map_or(RATE, |r| u32::from_le_bytes([r[0], r[1], r[2], r[3]])).max(1)
}

/// Samples of ch channels brought from their rate to the preview's one
fn at_rate(x: &[i16], ch: usize, rate: f32) -> Vec<i16> {
    let step = rate as f64 / RATE as f64;
    if step == 1.0 {
        return x.to_vec();
    }
    let n = x.len() / ch;
    let mut out = Vec::with_capacity((n as f64 / step) as usize * ch);
    for i in 0..(n as f64 / step) as usize {
        let p = i as f64 * step;
        let (k, t) = (p as usize, p.fract());
        for c in 0..ch {
            let (a, b) = (x[k * ch + c] as f64, x[(k + 1).min(n - 1) * ch + c] as f64);
            out.push((a + (b - a) * t) as i16);
        }
    }
    out
}

/// 16-bit samples of a wav, both channels in turn
fn wav_samples(b: &[u8]) -> Vec<i16> {
    let mut p = 12;
    while p + 8 <= b.len() {
        let len = u32::from_le_bytes([b[p + 4], b[p + 5], b[p + 6], b[p + 7]]) as usize;
        if &b[p..p + 4] == b"data" {
            return b[p + 8..(p + 8 + len).min(b.len())].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        }
        p += 8 + len + (len & 1);
    }
    Vec::new()
}

fn to_wav(pcm: &[i16]) -> Vec<u8> {
    let size = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + size as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + size).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 4).to_le_bytes());
    w.extend_from_slice(&4u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&size.to_le_bytes());
    for v in pcm {
        w.extend_from_slice(&v.to_le_bytes());
    }
    w
}

/// The game's sound from the given second on, with the track under it. The track is mixed as in the recording
fn mix_sound(game: &[i16], from: f32, music: &[i16], music_from: f32) -> Vec<i16> {
    let at = |s: f32| (s.max(0.0) * RATE as f32) as usize * 2;
    let game = &game[at(from).min(game.len())..];
    let m0 = at(music_from);
    game.iter()
        .enumerate()
        .map(|(i, g)| {
            let m = if music.is_empty() { 0.0 } else { music[(m0 + i) % music.len()] as f32 * clipforge_core::rec::pixel::MUSIC_VOL };
            ((*g as f32 + m) * VOLUME).clamp(-32768.0, 32767.0) as i16
        })
        .collect()
}

/// real: folder with the sounds of the player's Terraria
fn load(real: Option<&std::path::Path>) -> Option<Arc<Vec<Scene>>> {
    let res = clipforge_core::rec::pixel::res_dir();
    let dir = res.join("preview");
    let wav = |n: String| std::fs::read(dir.join(n)).map(|b| wav_samples(&b)).unwrap_or_default();
    let mut out = Vec::new();
    for ((name, _), hits) in SCENES.into_iter().zip([RIFLE_HITS, PISTOL_HITS, SWORD_HITS]) {
        let data = std::fs::read(dir.join(format!("{name}.mjpg"))).ok()?;
        let frames = split_frames(&data);
        if frames.is_empty() {
            return None;
        }
        let mut pixel = wav(format!("{name}_pixel.wav"));
        if let Some(real) = real {
            swap_sounds(&mut pixel, hits, &res.join("sounds"), real);
        }
        out.push(Scene { data, frames, plain: wav(format!("{name}_plain.wav")), pixel });
    }
    Some(Arc::new(out))
}

pub(crate) fn decode(jpg: &[u8]) -> Option<(Handle, Handle)> {
    let img = image::load_from_memory_with_format(jpg, image::ImageFormat::Jpeg).ok()?.into_rgba8();
    let (w, h) = (img.width(), img.height() / 2);
    let mut top = img.into_raw();
    let mut low = top.split_off((w * h * 4) as usize);
    low.truncate((w * h * 4) as usize);
    Some((Handle::from_rgba(w, h, top), Handle::from_rgba(w, h, low)))
}

/// Plays a sound from memory in the background; an empty one stops what's playing
#[cfg(windows)]
fn play(wav: Vec<u8>) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    // Windows reads the buffer while the sound plays, so the old one may go only after it's stopped
    static NOW: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
    let mut now = NOW.lock().unwrap();
    unsafe {
        PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
        *now = wav;
        if !now.is_empty() {
            PlaySoundW(now.as_ptr().cast(), std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
        }
    }
}
#[cfg(not(windows))]
fn play(_: Vec<u8>) {}

/// Looks for Terraria, then loads the preview with the sounds that will be in the recording
fn find_and_load() -> Task<Msg> {
    let work = || {
        let real = clipforge_core::rec::terraria::unpack();
        (load(real.as_deref()), real.is_some())
    };
    Task::perform(blocking(work), |(s, real)| Msg::Px(PxMsg::Loaded(s, real)))
}

impl App {
    pub(crate) fn look_shown(&self) -> bool {
        self.tab == crate::tab::DEMO && self.wz_step() == 2
    }

    /// The preview runs only while it's on screen; in the background it just gets its first frame
    fn px_shown(&self) -> bool {
        self.look_shown() && !self.px.missing && (self.focused || self.px.shot.is_none())
    }

    pub(crate) fn px_sub(&self) -> Option<Subscription<Msg>> {
        self.px_shown().then(|| iced::time::every(TICK).map(|t| Msg::Px(PxMsg::Tick(t))))
    }

    /// Called every second: the preview went off screen, so its sound stops too
    pub(crate) fn px_hush(&mut self) {
        if self.px.sound && !self.px_shown() {
            self.px.sound = false;
            play(Vec::new());
        }
    }

    fn px_sound(&mut self) {
        let (px, fx) = (&mut self.px, &self.clip.fx);
        let (true, Some(sc)) = (px.sound, px.scenes.as_ref().and_then(|s| s.get(px.scene))) else { return play(Vec::new()) };
        let now = Instant::now();
        let from = px.from.map_or(0.0, |t| (now - t).as_secs_f32());
        let started = *px.music_from.get_or_insert(now);
        let n = fx.pixel_track;
        if n > 0 && px.track.as_ref().is_none_or(|t| t.0 != n) {
            px.track = Some((n, std::fs::read(clipforge_core::rec::pixel::music_file(n)).map(|b| at_rate(&wav_samples(&b), 2, wav_rate(&b) as f32)).unwrap_or_default()));
        }
        let music = px.track.as_ref().filter(|_| n > 0).map_or(&[][..], |t| &t.1);
        let game = if fx.pixel_sounds { &sc.pixel } else { &sc.plain };
        play(to_wav(&mix_sound(game, from, music, (now - started).as_secs_f32())));
    }

    fn px_go(&mut self, scene: usize) {
        self.px.scene = scene;
        self.px.from = Some(Instant::now());
        if self.px.sound {
            self.px_sound();
        }
    }

    pub(crate) fn px_update(&mut self, m: PxMsg) -> Task<Msg> {
        match m {
            PxMsg::Tick(t) => {
                self.now = t;
                let on = self.clip.fx.pixel;
                let px = &mut self.px;
                if !px.asked {
                    px.asked = true;
                    px.split = 0.5;
                    return find_and_load();
                }
                let Some(scenes) = px.scenes.clone() else { return Task::none() };
                let dt = px.last.map_or(0.0, |l| (t - l).as_secs_f32());
                px.last = Some(t);
                // after a pause (another step, another window) the scene goes on from its start
                if dt > 0.5 {
                    self.px_go(self.px.scene);
                    return Task::none();
                }
                px.clock += dt;
                // idle: sways while the mode is off, the whole picture is pixel once it's on
                if !px.held {
                    let to = if on { 0.0 } else { 0.5 + 0.3 * (px.clock * 0.9).sin() };
                    px.split += (to - px.split) * (1.0 - (-dt * 7.0).exp());
                }
                let sec = px.from.map_or(0.0, |f| (t - f).as_secs_f32());
                if sec >= scenes[px.scene].secs() {
                    let next = (px.scene + 1) % scenes.len();
                    self.px_go(next);
                    return Task::none();
                }
                let (s, k) = (px.scene, (sec * FPS) as usize);
                if px.decoding || px.shot.as_ref().is_some_and(|x| (x.0, x.1) == (s, k)) {
                    return Task::none();
                }
                px.decoding = true;
                return Task::perform(blocking(move || decode(&scenes[s].data[scenes[s].frames[k].clone()])), move |p| Msg::Px(PxMsg::Shot(s, k, p)));
            }
            PxMsg::Loaded(s, real) => {
                self.px.real = real;
                self.px.looked = true;
                self.px.track = None;
                self.px.missing = s.is_none();
                self.px.scenes = s;
                self.px.from = Some(Instant::now());
                if self.px.sound {
                    self.px_sound();
                }
            }
            PxMsg::FindGame => {
                let ask = || rfd::FileDialog::new().set_title(t!("Folder with Terraria")).pick_folder().map(|d| clipforge_core::rec::terraria::choose(&d));
                return Task::perform(blocking(ask), |r| Msg::Px(PxMsg::Game(r)));
            }
            PxMsg::Game(None) => {}
            PxMsg::Game(Some(ok)) => {
                self.px.wrong = !ok;
                if ok {
                    return find_and_load();
                }
            }
            PxMsg::Shot(s, k, pair) => {
                self.px.decoding = false;
                if let Some((a, b)) = pair {
                    self.px.shot = Some((s, k, a, b));
                }
            }
            PxMsg::Move(x) => {
                self.px.held = true;
                self.px.split = x;
            }
            PxMsg::Leave => self.px.held = false,
            PxMsg::Scene(i) => self.px_go(i),
            PxMsg::Sound => {
                self.px.sound = !self.px.sound;
                self.px.music_from = None;
                self.px_go(self.px.scene);
                if !self.px.sound {
                    play(Vec::new());
                }
            }
            PxMsg::On(on) => {
                self.clip.fx.pixel = on;
                // clicked on the picture: let it show the result instead of holding the divider at the cursor
                self.px.held = false;
                self.save_clip(Some((SW_ON, on)));
            }
            PxMsg::Part(i, on) => {
                let fx = &mut self.clip.fx;
                *[&mut fx.pixel_weapons, &mut fx.pixel_hud, &mut fx.pixel_sounds][i as usize] = on;
                self.save_clip(Some((SW_PART + i, on)));
                if self.px.sound && i == 2 {
                    self.px_sound();
                }
            }
            PxMsg::Track(n) => {
                self.clip.fx.pixel_track = n;
                self.save_clip(None);
                // a picked track is played right away
                if n > 0 && !self.px.missing {
                    self.px.sound = true;
                    self.px.music_from = None;
                }
                if self.px.sound {
                    self.px_sound();
                }
            }
        }
        Task::none()
    }

    fn px_preview(&self) -> Element<'_, Msg> {
        let px = &self.px;
        let Some((_, _, plain, pixel)) = &px.shot else {
            return container(text(t!("loading the preview...")).font(MONO).size(12).color(col(DIM))).center(Length::Fill).style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.3))),
                border: Border { color: col(LINE_HI), width: 1.0, radius: RADIUS.into() },
                ..Default::default()
            }).into();
        };
        let pic = Canvas::new(Pair { plain: plain.clone(), pixel: pixel.clone(), split: px.split }).width(Length::Fill).height(Length::Fill);
        let on = self.ease((2, H::Switch(SW_ON)), self.clip.fx.pixel, 0.4);
        let marks = Canvas::new(Marks { split: px.split, on, name: t!("pixel world"), heart: true, moved: |x| Msg::Px(x.map_or(PxMsg::Leave, PxMsg::Move)) }).width(Length::Fill).height(Length::Fill);
        let over = mouse_area(stack![pic, marks])
            .on_press(Msg::Px(PxMsg::On(!self.clip.fx.pixel)))
            .interaction(mouse::Interaction::Pointer);

        let len = px.scenes.as_ref().and_then(|s| s.get(px.scene)).map_or(1.0, Scene::secs);
        let done = px.from.map_or(0.0, |f| self.now.saturating_duration_since(f).as_secs_f32() / len).clamp(0.0, 1.0);
        let pills = row(SCENES.iter().enumerate().map(|(i, (_, name))| {
            let cur = i == px.scene;
            let hid = H::St(HV_SCENE + i as u32);
            let (h, sl) = (self.hv(hid), self.sel(hid, cur));
            // how far the scene has played
            let p = if cur { done } else { 0.0 };
            let line = container(container(Space::new()).width(46.0 * p).height(2).style(|_| crate::bg(col(ACC)))).width(46).style(|_| crate::bg(white(0.18)));
            let b = container(column![text(clipforge_core::i18n::tr(name)).font(MONO_B).size(11.5).color(mix(fade(Color::WHITE, 0.65 + 0.35 * h), Color::WHITE, sl)), line].spacing(5).align_x(iced::Alignment::Center))
                .padding([6, 10])
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba8(12, 11, 18, 0.62 + 0.2 * sl))),
                    border: Border { color: mix(white(0.1 + 0.1 * h), ca(ACC, 0.7), sl), width: 1.0, radius: 9.0.into() },
                    ..Default::default()
                });
            mouse_area(b).on_press(Msg::Px(PxMsg::Scene(i))).on_enter(Msg::Hover(hid, true)).on_exit(Msg::Hover(hid, false)).interaction(mouse::Interaction::Pointer).into()
        }))
        .spacing(6);
        let snd_id = H::St(HV_SOUND);
        let (h, sl) = (self.hv(snd_id), self.sel(snd_id, px.sound));
        let label = if px.sound { t!("sound is on") } else { t!("with sound") };
        let snd = container(
            row![Canvas::new(Bars { t: if px.sound { px.clock } else { -1.0 } }).width(14).height(12), text(label).font(MONO_B).size(11.5).color(mix(fade(Color::WHITE, 0.75 + 0.25 * h), col(INK_DARK), sl))]
                .spacing(8)
                .align_y(iced::Alignment::Center),
        )
        .padding([8, 12])
        .style(move |_| container::Style {
            background: Some(if sl > 0.5 { grad(1.0) } else { Background::Color(Color::from_rgba8(12, 11, 18, 0.66 + 0.2 * h)) }),
            border: Border { color: white(0.12 + 0.12 * h), width: 1.0, radius: 9.0.into() },
            ..Default::default()
        });
        let snd = mouse_area(snd).on_press(Msg::Px(PxMsg::Sound)).on_enter(Msg::Hover(snd_id, true)).on_exit(Msg::Hover(snd_id, false)).interaction(mouse::Interaction::Pointer);
        let bar = container(row![pills, space::horizontal(), snd].align_y(iced::Alignment::Center)).padding(10).width(Length::Fill).height(Length::Fill).align_y(iced::Alignment::End);
        stack![over, bar].into()
    }

    /// The two big looks side by side, first on the Effects step; what's inside the ones turned on goes under them
    pub(crate) fn look_cards(&self) -> Element<'_, Msg> {
        let fx = &self.clip.fx;
        let new = container(text(t!("NEW")).font(MONO_B).size(9.5).color(col(INK_DARK))).padding([2, 6]).style(|_| container::Style {
            background: Some(grad(1.0)),
            border: Border { radius: 4.0.into(), ..Default::default() },
            ..Default::default()
        });
        let pixel = self.look_card(
            (!self.px.missing).then(|| self.px_preview()),
            row![text(t!("Pixel world")).font(crate::HEAD).size(20).color(Color::WHITE), new].spacing(10).align_y(iced::Alignment::Center).into(),
            t!("The clip turns into an old pixel-art game: weapons become sprites, health is drawn as hearts, shots and hits get their own sounds. Only in the recording, your CS2 stays as it is."),
            self.switch(SW_ON, fx.pixel, t!("Record in the Pixel world"), t!("A click on the picture works too"), Msg::Px(PxMsg::On(!fx.pixel))),
            self.ease((3, H::Switch(SW_ON)), fx.pixel, 0.4),
        );
        let cards = crate::equal::equal(vec![pixel, self.edit_card()], 16.0);
        column![cards, self.px_parts(), self.edit_parts()].into()
    }

    /// A look: its preview, what it does and the switch
    pub(crate) fn look_card<'a>(&self, preview: Option<Element<'a, Msg>>, title: Element<'a, Msg>, about: &'a str, switch: Element<'a, Msg>, glow: f32) -> Element<'a, Msg> {
        let about = text(about).size(13).color(mix(col(DIM), col(TEXT), 0.35));
        let pic: Element<Msg> = match preview {
            Some(p) => crate::aspect::aspect(p, 16.0 / 9.0).into(),
            None => Space::new().into(),
        };
        container(column![pic, column![title, switch, about].spacing(6).padding([0, 4])].spacing(16))
            .padding(16)
            .width(Length::Fill)
            .style(move |_| {
                let mut st = crate::card_style(1.0, 0.0);
                st.border.color = mix(st.border.color, ca(ACC, 0.6), glow);
                st.shadow = crate::sh(iced::Shadow { color: mix(Color::from_rgba(0.0, 0.0, 0.0, 0.25), ca(ACC, 0.28), glow), offset: iced::Vector::new(0.0, 14.0 * (1.0 - glow)), blur_radius: 34.0 });
                st
            })
            .into()
    }

    /// What's inside a look: a panel under the cards, slides out once the look is on
    pub(crate) fn look_parts<'a>(&self, sw: u8, on: bool, title: &'a str, body: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
        let p = self.ease((1, H::Switch(sw)), on, 0.3);
        if p <= 0.0 {
            return Space::new().into();
        }
        let panel = container(column![text(title).font(crate::UI_M).size(15).color(Color::WHITE), body.into()].spacing(8)).padding([16, 20]).width(Length::Fill).style(|_| crate::card_style(1.0, 0.0));
        crate::reveal::reveal(container(panel).padding(iced::Padding { top: 16.0, ..iced::Padding::ZERO }), p).into()
    }

    fn px_parts(&self) -> Element<'_, Msg> {
        let fx = &self.clip.fx;
        let sounds = if self.px.real {
            t!("Taken from your Terraria, and so is the music")
        } else {
            t!("Shots, hits and steps, other players' shots are quieter")
        };
        let part = |i: u8, v: bool, label: &'static str, hint: &'static str| self.switch(SW_PART + i, v, label, hint, Msg::Px(PxMsg::Part(i, !v)));
        let tracks = row([t!("None"), t!("Track 1"), t!("Track 2")].into_iter().enumerate().map(|(i, name)| {
            self.pill(H::St(HV_TRACK + i as u32), name, fx.pixel_track == i as u32, Msg::Px(PxMsg::Track(i as u32)))
        }))
        .spacing(6);
        let music = row![text(t!("Music")).font(crate::UI_M).size(14).color(col(TEXT)), space::horizontal(), tracks].spacing(12).align_y(iced::Alignment::Center).padding([6, 0]);
        let game = (self.px.looked && !self.px.real).then(|| {
            let note = if self.px.wrong { t!("No Terraria sounds in this folder") } else { t!("Have Terraria? The sounds will come from it") };
            let color = if self.px.wrong { col(crate::RED) } else { col(DIM) };
            row![
                text(note).size(12.5).color(color).width(Length::Fill),
                self.pill(H::St(HV_GAME), t!("Show folder"), false, Msg::Px(PxMsg::FindGame)),
            ]
            .spacing(12)
            .align_y(iced::Alignment::Center)
        });
        let left = column![
            part(0, fx.pixel_weapons, t!("Weapons"), t!("Every gun and knife becomes a sprite")),
            part(1, fx.pixel_hud, t!("Hearts and HUD"), t!("Framed radar, hearts, red edges on damage")),
        ]
        .spacing(2);
        let right = column![part(2, fx.pixel_sounds, t!("Sounds"), sounds), game, music].spacing(2);
        self.look_parts(SW_ON, fx.pixel, t!("Pixel world: what's in it"), crate::equal::equal(vec![left.into(), right.into()], 32.0))
    }
}

/// Left of the divider the usual game, right of it the changed one
pub(crate) struct Pair {
    pub plain: Handle,
    pub pixel: Handle,
    pub split: f32,
}

impl canvas::Program<Msg> for Pair {
    type State = ();
    fn draw(&self, _: &(), r: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(r, b.size());
        let x = (self.split * b.width).round();
        let full = Rectangle::with_size(b.size());
        let mut half = |h: &Handle, x0: f32, x1: f32| {
            if x1 - x0 < 0.5 {
                return;
            }
            // only the outer corners are round. The image shader of iced 0.14 takes the corners mirrored
            // (left ↔ right, top ↔ bottom), hence the swap
            let (r, l) = (if x0 <= 0.0 { RADIUS } else { 0.0 }, if x1 >= b.width { RADIUS } else { 0.0 });
            let radius = iced::border::Radius { top_left: l, bottom_left: l, top_right: r, bottom_right: r };
            let img = iced::advanced::image::Image { border_radius: radius, ..iced::advanced::image::Image::new(h.clone()) };
            f.with_clip(Rectangle { x: x0, y: 0.0, width: x1 - x0, height: b.height }, |f| {
                f.draw_image(full, img);
            });
        };
        half(&self.plain, 0.0, x);
        half(&self.pixel, x, b.width);
        vec![f.into_geometry()]
    }
}

/// Everything over the picture: the divider with a handle, names of the halves, the frame
pub(crate) struct Marks {
    pub split: f32,
    pub on: f32,
    /// name of the right half
    pub name: &'static str,
    /// a pixel heart on the handle, otherwise two arrows
    pub heart: bool,
    /// the cursor: 0..1 of the width, None once it has left
    pub moved: fn(Option<f32>) -> Msg,
}

const HEART: [&str; 8] = [".kk...kk.", "krrk.krrk", "krwrkrrrk", "krrrrrrrk", ".krrrrrk.", "..krrrk..", "...krk...", "....k...."];

impl canvas::Program<Msg> for Marks {
    /// whether the cursor was inside
    type State = bool;
    fn update(&self, inside: &mut bool, e: &iced::Event, b: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<Msg>> {
        if !matches!(e, iced::Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft)) {
            return None;
        }
        let at = cursor.position_in(b);
        let was = std::mem::replace(inside, at.is_some());
        match at {
            Some(p) => Some(canvas::Action::publish((self.moved)(Some((p.x / b.width).clamp(0.0, 1.0))))),
            None if was => Some(canvas::Action::publish((self.moved)(None))),
            None => None,
        }
    }
    fn draw(&self, _: &bool, r: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(r, b.size());
        let (w, h) = (b.width, b.height);
        let x = (self.split * w).round();
        // at the edges the divider leaves the picture alone
        let a = (x.min(w - x) / 26.0).clamp(0.0, 1.0);
        if a > 0.0 {
            for (wd, al) in [(10.0, 0.10), (6.0, 0.18), (2.0, 1.0)] {
                f.fill_rectangle(Point::new(x - wd / 2.0, 0.0), Size::new(wd, h), if wd > 2.0 { ca(ACC, al * a) } else { fade(Color::WHITE, al * a) });
            }
            let c = Point::new(x, h * 0.5);
            f.fill(&Path::circle(c, 19.0), Color::from_rgba8(14, 12, 22, 0.94 * a));
            f.stroke(&Path::circle(c, 19.0), Stroke::default().with_width(2.0).with_color(fade(Color::WHITE, a)));
            if !self.heart {
                for d in [-1.0, 1.0] {
                    let tri = Path::new(|p| {
                        p.move_to(Point::new(c.x + d * 11.0, c.y));
                        p.line_to(Point::new(c.x + d * 4.0, c.y - 5.5));
                        p.line_to(Point::new(c.x + d * 4.0, c.y + 5.5));
                        p.close();
                    });
                    f.fill(&tri, fade(Color::WHITE, a));
                }
            }
            let px = 2.5;
            for (j, line) in HEART.iter().enumerate().take(if self.heart { HEART.len() } else { 0 }) {
                for (i, ch) in line.bytes().enumerate() {
                    let color = match ch {
                        b'k' => 0x5a0f1a,
                        b'r' => 0xe0263c,
                        b'w' => 0xffd9d0,
                        _ => continue,
                    };
                    f.fill_rectangle(Point::new(c.x - 4.5 * px + i as f32 * px, c.y - 3.7 * px + j as f32 * px), Size::new(px, px), fade(col(color), a));
                }
            }
        }
        // names of the halves stay on their own side of the divider
        let mut name = |s: &str, left: bool| {
            let tw = s.chars().count() as f32 * 6.6;
            let room = if left { x } else { w - x };
            let a = ((room - tw - 34.0) / 30.0).clamp(0.0, 1.0);
            if a <= 0.0 {
                return;
            }
            let bx = if left { x - tw - 32.0 } else { x + 14.0 };
            let p = Path::rounded_rectangle(Point::new(bx, 12.0), Size::new(tw + 18.0, 24.0), 7.0.into());
            f.fill(&p, if left { Color::from_rgba8(12, 11, 18, 0.72 * a) } else { ca(ACC, 0.92 * a) });
            f.fill_text(canvas::Text {
                content: s.to_string(),
                position: Point::new(bx + 9.0, 24.0),
                color: fade(if left { Color::WHITE } else { col(INK_DARK) }, a),
                size: 11.0.into(),
                font: MONO_B,
                align_y: iced::alignment::Vertical::Center,
                ..Default::default()
            });
        };
        name(t!("usual CS2"), true);
        name(self.name, false);
        let edge = Path::rounded_rectangle(Point::new(0.5, 0.5), Size::new(w - 1.0, h - 1.0), RADIUS.into());
        f.stroke(&edge, Stroke::default().with_width(1.0 + self.on).with_color(mix(white(0.14), ca(ACC, 0.9), self.on)));
        vec![f.into_geometry()]
    }
}

/// Little equalizer on the sound button: moves while the sound is on
struct Bars {
    t: f32,
}

impl canvas::Program<Msg> for Bars {
    type State = ();
    fn draw(&self, _: &(), r: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(r, b.size());
        for i in 0..4 {
            let k = if self.t < 0.0 { [0.35, 0.7, 0.5, 0.3][i] } else { 0.55 + 0.45 * (self.t * (7.0 + i as f32 * 1.7) + i as f32 * 1.3).sin() };
            let h = (b.height * k).max(2.0);
            f.fill_rectangle(Point::new(i as f32 * 4.0, b.height - h), Size::new(2.0, h), if self.t < 0.0 { fade(Color::WHITE, 0.8) } else { col(INK_DARK) });
        }
        vec![f.into_geometry()]
    }
}

/// Note in place of the HUD choice while the pixel one is on
pub(crate) fn hud_note<'a>() -> Element<'a, Msg> {
    container(text(t!("The HUD now comes from the Pixel world. To pick another one, turn off \"Hearts and HUD\" there.")).size(12.5).color(col(TEXT)))
        .padding([10, 14])
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(ca(ACC, 0.08))),
            border: Border { color: ca(ACC, 0.35), width: 1.0, radius: 10.0.into() },
            ..Default::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_files_load() {
        let s = load(None).expect("res/pixel/preview");
        for sc in s.iter() {
            // picture and sound of a scene are of the same length
            for snd in [&sc.plain, &sc.pixel] {
                assert!((snd.len() as f32 / 2.0 / RATE as f32 - sc.secs()).abs() < 0.12, "{} {}", snd.len(), sc.secs());
            }
            assert!(decode(&sc.data[sc.frames[0].clone()]).is_some());
        }
    }

    /// Swapping the sounds for silence leaves what the game itself added: the preview gets quieter
    /// wherever they were, so the list of hits really is what's heard there
    #[test]
    fn preview_sounds_are_found() {
        let own = clipforge_core::rec::pixel::res_dir().join("sounds");
        let dir = std::env::temp_dir().join(format!("fraglight_silence_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (_, name, ..) in [RIFLE_HITS, PISTOL_HITS, SWORD_HITS].concat() {
            std::fs::copy(own.join("mute.wav"), dir.join(format!("{name}.wav"))).unwrap();
        }
        let power = |s: &[i16]| s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>();
        let (a, b) = (load(None).unwrap(), load(Some(&dir)).unwrap());
        let left: Vec<f64> = a.iter().zip(b.iter()).map(|(a, b)| power(&b.pixel) / power(&a.pixel)).collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(left[0] < 0.5 && left[1] < 0.9 && left[2] < 0.35, "{left:?}");
    }

    #[test]
    fn rate_is_changed() {
        assert_eq!(at_rate(&[0, 100, 10, 110, 20, 120, 30, 130], 2, RATE as f32 * 2.0), [0, 100, 20, 120]);
        assert_eq!(at_rate(&[0, 10], 1, RATE as f32 / 2.0), [0, 5, 10, 10]);
        assert!(at_rate(&[], 2, 44_100.0).is_empty());
    }

    #[test]
    fn sound_is_mixed_from_the_middle() {
        let game = vec![1000i16; RATE as usize * 2];
        let m = mix_sound(&game, 0.5, &[10_000, 0], 0.0);
        assert_eq!(m.len(), RATE as usize);
        assert_eq!((m[0], m[1]), (1400, 700));
        assert!(mix_sound(&game, 9.0, &[], 0.0).is_empty());
        assert_eq!(wav_samples(&to_wav(&m)), m);
    }

    /// A real mouse over the laid out cards: every control is there and sends its own message
    #[test]
    fn cards_react_to_the_mouse() {
        use iced::advanced::renderer::Headless;
        use iced_runtime::user_interface::{Cache, UserInterface};
        let mut app = App::new().0;
        let fx = &mut app.clip.fx;
        *fx = clipforge_core::clip::Fx { pixel: true, edit_fx: true, ..Default::default() };
        let s = load(None).expect("res/pixel/preview");
        let (a, b) = decode(&s[0].data[s[0].frames[0].clone()]).unwrap();
        app.px.shot = Some((0, 0, a, b));
        app.px.scenes = Some(s);
        app.ed_first_frame();
        // Terraria wasn't found: the card offers to show its folder
        app.px.looked = true;
        let mut r = iced::futures::executor::block_on(<Renderer as Headless>::new(crate::UI, 14.0.into(), Some("tiny-skia"))).unwrap();
        let mut ui = UserInterface::build(app.look_cards(), Size::new(1260.0, 1400.0), Cache::new(), &mut r);
        let mut seen = std::collections::BTreeMap::new();
        for y in (6..1400).step_by(12) {
            for x in (6..1260).step_by(14) {
                let at = Point::new(x as f32, y as f32);
                let left = mouse::Button::Left;
                let mut out = Vec::new();
                for e in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(left), mouse::Event::ButtonReleased(left)] {
                    ui.update(&[iced::Event::Mouse(e)], mouse::Cursor::Available(at), &mut r, &mut iced::advanced::clipboard::Null, &mut out);
                }
                let mut hits: Vec<String> = out.iter().filter_map(|m| if let Msg::Px(_) | Msg::Ed(_) = m { Some(format!("{m:?}")) } else { None }).collect();
                hits.retain(|m| !m.contains("Move(") && !m.contains("Leave"));
                // one click does one thing
                assert!(hits.len() <= 1, "{hits:?} at {x},{y}");
                for h in hits {
                    *seen.entry(h).or_insert(0) += 1;
                }
            }
        }
        let want = [
            "Px(On(false))", "Px(Scene(0))", "Px(Scene(1))", "Px(Scene(2))", "Px(Sound)", "Px(FindGame)",
            "Px(Part(0, false))", "Px(Part(1, false))", "Px(Part(2, false))", "Px(Track(0))", "Px(Track(1))", "Px(Track(2))",
            "Ed(On(false))", "Ed(Part(0, false))", "Ed(Part(1, false))", "Ed(Part(2, false))", "Ed(Part(3, false))",
            "Ed(Part(4, false))", "Ed(Part(5, false))",
        ];
        for w in want {
            assert!(seen.contains_key(w), "{w} in {seen:?}");
        }
        assert_eq!(seen.len(), want.len(), "{seen:?}");
    }
}
