// Demo tab wizard: Moments → Video → Effects → Camera → Sound → Skins → Render,
// with the step bar on top and Back / Next at the bottom. The clip settings (clip.json) are shared by all steps.
use crate::{App, H, Msg, blocking, ca, col, fade, grad, mix, white};
use crate::{ACC, DIM, INK_DARK, LINE, LINE_HI, MONO, MONO_B, TEXT, UI_M};
use clipforge_core::clip::{self, BLUR_SAMPLES, GAP};
use clipforge_core::ffmpeg;
use clipforge_core::settings::{RATIOS, RESOLUTIONS};
use iced::widget::{Space, column, container, mouse_area, row, slider, space, text, text_input};
use iced::{Background, Border, Color, Element, Length, Shadow, Task, Vector, mouse};
use std::time::Instant;

pub const STEPS: [&str; 7] = ["Moments", "Video", "Effects", "Camera", "Sound", "Skins", "Render"];

// hover ids: H::St(..)
const HV_STEP: u32 = 0; // + step
const HV_BACK: u32 = 20;
const HV_NEXT: u32 = 21;
const HV_RATIO: u32 = 30; // +i
const HV_RES: u32 = 40; // +i
const HV_BLUR: u32 = 60; // +i
const HV_LEN: u32 = 64; // +i
// switches (H::Switch): Settings uses 0 and 1
const SW_STRETCH: u8 = 10;
const SW_MERGE: u8 = 11;
const SW_KEEP: u8 = 12;
const SW_BLUR: u8 = 13;
const SW_SHORT: u8 = 14;
const SW_GPU: u8 = 15;
const SW_TRIM: u8 = 16;
const SW_GAPS: u8 = 17;
const SW_PHONE: u8 = 18;
// effects and camera: SW_FX + Fx flag number
const SW_FX: u8 = 30;
const HV_GFX: u32 = 70; // +i
// 80..84: HUD cards (hud_view.rs)
const HV_FLASH: u32 = 90; // +i
const HV_VOICE: u32 = 100; // +i
const HV_PICK_HUD: u32 = 110;

/// Fx flags that are toggled by switches
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxFlag {
    Slowmo,
    Damage,
    KillFlash,
    HsZoom,
    Xray,
    HideDemoUi,
    Keys,
    CamVictim,
    ReplayMark,
    ReplayVoice,
    VoiceTail,
    Nick,
    VoiceHud,
    Rain,
}

impl FxFlag {
    fn get(self, f: &clip::Fx) -> bool {
        match self {
            FxFlag::Slowmo => f.slowmo,
            FxFlag::Damage => f.damage,
            FxFlag::KillFlash => f.kill_flash,
            FxFlag::HsZoom => f.hs_zoom,
            FxFlag::Xray => f.xray,
            FxFlag::HideDemoUi => f.hide_demo_ui,
            FxFlag::Keys => f.keys,
            FxFlag::CamVictim => f.cam_victim,
            FxFlag::ReplayMark => f.replay_mark,
            FxFlag::ReplayVoice => f.replay_voice,
            FxFlag::VoiceTail => f.voice_tail,
            FxFlag::Nick => f.nick,
            FxFlag::VoiceHud => f.voice_hud,
            FxFlag::Rain => f.rain,
        }
    }
    fn set(self, f: &mut clip::Fx, v: bool) {
        *match self {
            FxFlag::Slowmo => &mut f.slowmo,
            FxFlag::Damage => &mut f.damage,
            FxFlag::KillFlash => &mut f.kill_flash,
            FxFlag::HsZoom => &mut f.hs_zoom,
            FxFlag::Xray => &mut f.xray,
            FxFlag::HideDemoUi => &mut f.hide_demo_ui,
            FxFlag::Keys => &mut f.keys,
            FxFlag::CamVictim => &mut f.cam_victim,
            FxFlag::ReplayMark => &mut f.replay_mark,
            FxFlag::ReplayVoice => &mut f.replay_voice,
            FxFlag::VoiceTail => &mut f.voice_tail,
            FxFlag::Nick => &mut f.nick,
            FxFlag::VoiceHud => &mut f.voice_hud,
            FxFlag::Rain => &mut f.rain,
        } = v;
    }
    fn sw(self) -> u8 {
        SW_FX + self as u8
    }
}

/// Recording graphics: id, name, caption, badge (all translated where drawn)
const GFX: [(&str, &str, &str, &str); 4] = [
    ("game", "As in game", "no processing · fastest", ""),
    ("light", "New light", "sun, lamps, fire, real shadows", ""),
    ("ultra", "Max quality", "2x resolution · no grain or jaggies", "MAX"),
    ("potato", "Potato", "no lighting or shadows", "LOL"),
];
const GFX_HELP: [&str; 4] = [
    "The game is recorded as is, without ReShade. Fastest render.",
    "I light the recording anew: the sun of the map with real shadows, clouds, haze and rays between the houses, lamps, and light from fire, blasts and shots. The game itself is recorded as usual. Takes more time: a 10-second moment about a minute longer. The first time on a map I also prepare its shadows.",
    "The cleanest picture: the game is recorded at twice the needed size and scaled down when assembled, so no jaggies, sharper textures, averaged noise. ReShade uses its own grain-free preset. Needs a virtual resolution above your screen's (AMD VSR or NVIDIA DSR).",
    "The meme highlight look: no lighting or shadows, blurry textures. Only on while recording, your CS2 settings stay as they are.",
];
const FLASH_COLORS: [(&str, &str, u32); 3] = [("pink", "Pink", 0xff7ad9), ("white", "White", 0xffffff), ("gold", "Gold", 0xffc857)];
const VOICE_MODES: [(&str, &str); 4] = [("none", "Off"), ("all", "All"), ("team", "Teammates"), ("enemy", "Enemies")];

fn gfx_of(f: &clip::Fx) -> &'static str {
    if f.potato {
        "potato"
    } else if f.rtx {
        "ultra"
    } else if f.light {
        "light"
    } else {
        "game"
    }
}

#[derive(Debug, Clone)]
pub enum CMsg {
    Step(usize),
    /// to the cards of the HUD in the Effects step
    FindHud,
    HudPlace(crate::hud_view::Place),
    HudStop,
    /// what this PC needs for Max quality
    UltraAsk,
    UltraGot(u32, clipforge_core::rec::display::UltraCheck),
    Gpu(Option<String>),
    Aspect(&'static str),
    Res(&'static str),
    Stretch(bool),
    Merge(bool),
    Keep(bool),
    Phone(bool),
    Fps(u32),
    Fov(u32),
    Blur(bool),
    Samples(u32),
    Len(f32),
    Short(bool),
    UseGpu(bool),
    Trim(bool),
    Gaps(bool),
    /// numeric field: 0/1 before/after, 2..5 viewmodel fov/x/y/z
    Num(u8, String),
    Fx(FxFlag, bool),
    Gfx(&'static str),
    Hud(&'static str),
    /// who gets another model, and which one
    Actors(&'static str),
    ActorsLook(&'static str),
    Flash(&'static str),
    Voice(&'static str),
    Tail(u32),
}

fn on_list(pairs: &[(bool, &str)], none: &str) -> String {
    let v: Vec<&str> = pairs.iter().filter(|p| p.0).map(|p| p.1).collect();
    if v.is_empty() { none.to_string() } else { v.join(" · ") }
}

impl App {
    /// Hardware encoder in ffmpeg (checked in the background at startup): None while still checking
    pub(crate) fn detect_gpu(&self) -> Task<Msg> {
        let hlae = self.settings.paths.hlae.clone();
        Task::perform(blocking(move || ffmpeg::detect_gpu_encoder(&hlae)), |g| Msg::Clip(CMsg::Gpu(g)))
    }

    fn picked_n(&self) -> usize {
        self.demo.picked_len()
    }

    /// Current step: without picked moments you can't go past the first one
    pub(crate) fn wz_step(&self) -> usize {
        if self.picked_n() > 0 { self.demo.step.min(STEPS.len() - 1) } else { 0 }
    }

    pub(crate) fn save_clip(&mut self, sw: Option<(u8, bool)>) {
        if let Some((id, on)) = sw {
            self.switch_to(id, on);
        }
        let _ = clip::save(&self.clip);
    }

    pub(crate) fn clip_update(&mut self, m: CMsg) -> Task<Msg> {
        self.now = Instant::now();
        let c = &mut self.clip;
        let mut sw = None;
        match m {
            CMsg::Step(i) => {
                self.demo.step = i.min(STEPS.len() - 1);
                self.shown = self.now;
                let top = iced::widget::operation::snap_to(crate::SCROLL_ID, iced::widget::scrollable::RelativeOffset::START);
                self.mus.leave();
                let ultra = if self.demo.step == 2 { self.ultra_ask() } else { Task::none() };
                return Task::batch([top, self.sk_sync(), self.music_enter(), ultra]);
            }
            CMsg::FindHud => return Task::batch([self.clip_update(CMsg::Step(2)), crate::hud_view::find()]),
            CMsg::HudPlace(p) => {
                self.hud_jump.start(p, self.now);
                return Task::none();
            }
            CMsg::UltraAsk => return self.ultra_ask(),
            CMsg::UltraGot(req, c) => {
                self.ultra_got(req, c);
                return Task::none();
            }
            CMsg::HudStop => {
                self.hud_jump.stop();
                return Task::none();
            }
            CMsg::Gpu(g) => {
                self.gpu = Some(g);
                return Task::none();
            }
            CMsg::Aspect(a) => {
                c.aspect = a.into();
                if !RESOLUTIONS.iter().any(|r| r.1 == a && r.0 == c.res_id) {
                    c.res_id = RESOLUTIONS.iter().find(|r| r.1 == a).map(|r| r.0.to_string()).unwrap_or_default();
                }
            }
            CMsg::Res(id) => c.res_id = id.into(),
            CMsg::Stretch(on) => {
                c.stretch = on;
                sw = Some((SW_STRETCH, on));
            }
            CMsg::Merge(on) => {
                c.merge.on = on;
                sw = Some((SW_MERGE, on));
            }
            CMsg::Keep(on) => {
                c.merge.keep = on;
                sw = Some((SW_KEEP, on));
            }
            CMsg::Phone(on) => {
                c.phone = on;
                sw = Some((SW_PHONE, on));
            }
            CMsg::Fps(v) => c.fps = v,
            CMsg::Fov(v) => c.fov = v,
            CMsg::Blur(on) => {
                c.blur = on;
                sw = Some((SW_BLUR, on));
            }
            CMsg::Samples(n) => c.blur_samples = n,
            CMsg::Len(v) => c.blur_len = v,
            CMsg::Short(on) => {
                c.blur_short = on;
                sw = Some((SW_SHORT, on));
            }
            CMsg::UseGpu(on) => {
                c.use_gpu = on;
                sw = Some((SW_GPU, on));
            }
            CMsg::Trim(on) => {
                c.trim = on;
                sw = Some((SW_TRIM, on));
            }
            CMsg::Gaps(on) => {
                c.cut_gaps = on;
                sw = Some((SW_GAPS, on));
            }
            CMsg::Fx(flag, on) => {
                flag.set(&mut c.fx, on);
                sw = Some((flag.sw(), on));
            }
            CMsg::Gfx(id) => {
                c.fx.rtx = id == "ultra";
                c.fx.ultra = id == "ultra";
                c.fx.light = id == "light";
                c.fx.potato = id == "potato";
                self.save_clip(None);
                return self.ultra_ask();
            }
            CMsg::Hud(id) => c.fx.hud = id.into(),
            CMsg::Actors(id) => c.fx.actors_who = id.into(),
            CMsg::ActorsLook(id) => {
                c.fx.actors_look = id.into();
                // a click on a model alone has to do something
                if !c.fx.dressed() {
                    c.fx.actors_who = "enemies".into();
                }
            }
            CMsg::Flash(id) => c.fx.flash_color = id.into(),
            CMsg::Voice(id) => c.voice = id.into(),
            CMsg::Tail(t) => c.tail_secs = t,
            CMsg::Num(k, s) => {
                // the field keeps what was typed ("-", "1."), the settings get only the number
                if let Ok(v) = s.trim().replace(',', ".").parse::<f64>() {
                    match k {
                        0 => c.pad.before = v.clamp(0.0, 30.0),
                        1 => c.pad.after = v.clamp(0.0, 30.0),
                        2 => c.vm.fov = v,
                        3 => c.vm.x = v,
                        4 => c.vm.y = v,
                        _ => c.vm.z = v,
                    }
                }
                self.nums.insert(k, s);
            }
        }
        self.save_clip(sw);
        Task::none()
    }

    // ---------- step summaries ----------

    pub(crate) fn step_sum(&self, i: usize) -> String {
        let c = &self.clip;
        let fx = &c.fx;
        match i {
            0 => {
                let n = self.picked_n();
                if n > 0 { t!("{n} selected", n) } else { t!("pick moments").into() }
            }
            1 => {
                let r = c.res();
                let blur = if c.blur { format!(" · blur {:.1}{}", c.blur_len, if c.blur_short { " 180°" } else { "" }) } else { String::new() };
                format!("{} · {} · {} fps{blur}", r.2, c.aspect, c.fps)
            }
            2 => {
                let hud = match fx.hud.as_str() {
                    "match" => "HUD FragLight",
                    "game" => t!("in-game HUD"),
                    _ => t!("killfeed"),
                };
                on_list(
                    &[
                        (fx.pixel, t!("pixel world")),
                        (fx.potato, t!("potato")),
                        (gfx_of(fx) == "ultra", t!("max quality")),
                        (gfx_of(fx) == "light", t!("new light")),
                        (gfx_of(fx) == "light" && fx.rain, t!("after rain")),
                        (fx.slowmo, "slow-mo"),
                        (fx.damage, t!("damage")),
                        (fx.kill_flash, t!("flash")),
                        (fx.hs_zoom, t!("HS zoom")),
                        (fx.edit_fx, t!("edit")),
                        (fx.xray, "x-ray"),
                        (fx.hud_mode() != "full", hud),
                        (fx.keys, t!("keys")),
                    ],
                    t!("no effects"),
                )
            }
            3 => on_list(&[(fx.cam_victim, t!("replay"))], t!("standard")),
            4 => {
                let v = voice_sum(&c.voice);
                c.music.as_ref().map_or(v.to_string(), |m| format!("♪ {} · {v}", m.title))
            }
            5 => {
                let skins = t!("replaced: {n}", n = self.sk.total);
                on_list(&[(self.sk.total > 0, &skins), (fx.dressed(), crate::skins_view::look_sum(&fx.actors_look))], t!("as in demo"))
            }
            _ => format!("≈ {}", self.est_size()),
        }
    }

    /// Size of the video by its length and settings, about
    pub(crate) fn est_size(&self) -> String {
        self.size_at(self.clip.mbps(self.gpu.as_ref().and_then(|g| g.as_deref())))
    }

    /// Size of its light copy
    pub(crate) fn est_phone(&self) -> String {
        let r = self.clip.res();
        self.size_at(if r.3.min(r.4) >= 900 { 14.0 } else { 8.0 })
    }

    fn size_at(&self, mbps: f64) -> String {
        let mb = self.demo.picked_secs(&self.clip) * mbps / 8.0;
        // it's a guess, so no 1287 MB
        if mb >= 1000.0 { t!("{gb} GB", gb = format!("{:.1}", mb / 1000.0)) } else { t!("{mb} MB", mb = (mb / 10.0).ceil() * 10.0) }
    }

    pub(crate) fn phone_switch(&self) -> Element<'_, Msg> {
        let on = self.clip.phone;
        self.switch(
            SW_PHONE,
            on,
            t!("For phone | Telegram"),
            t!("Makes a second file next to the video, a lighter one: up to 1080p and 60 fps. Easy to send in Telegram and watch on a phone. The main video stays the same, the render takes a bit longer"),
            Msg::Clip(CMsg::Phone(!on)),
        )
    }

    // ---------- view ----------

    /// Step bar: number (✓ when done), name and summary; steps 2+ are locked until moments are picked
    pub(crate) fn steps_bar(&self) -> Element<'_, Msg> {
        let cur = self.wz_step();
        let ready = self.picked_n() > 0;
        let mut items = row![].spacing(6);
        for (i, name) in STEPS.iter().enumerate() {
            let on = i == cur;
            let done = i < cur;
            let open = i == 0 || ready;
            let id = H::St(HV_STEP + i as u32);
            let h = if on || !open { 0.0 } else { self.hv(id) };
            let sl = self.sel(id, on);
            let num_c = if on { col(INK_DARK) } else if done { col(ACC) } else { col(DIM) };
            let num = container(text(if done { "✓".to_string() } else { (i + 1).to_string() }).font(MONO_B).size(12).color(num_c)).center_x(26).center_y(26).style(move |_| container::Style {
                background: Some(if sl > 0.02 { grad(sl) } else { Background::Color(white(0.03)) }),
                border: Border { color: if on { Color::TRANSPARENT } else if done { ca(ACC, 0.6) } else { col(LINE_HI) }, width: 1.0, radius: 13.0.into() },
                shadow: crate::sh(Shadow { color: mix(Color::TRANSPARENT, ca(0x7c6cff, 0.5), sl), offset: Vector::ZERO, blur_radius: 12.0 }),
                ..Default::default()
            });
            let a = if open { 1.0 } else { 0.45 };
            let label = column![
                text(clipforge_core::i18n::tr(name)).font(UI_M).size(14).color(fade(mix(mix(col(TEXT), Color::WHITE, h), Color::WHITE, sl), a)),
                text(self.step_sum(i)).font(MONO).size(10.5).color(fade(col(DIM), a)).wrapping(text::Wrapping::None),
            ]
            .spacing(2);
            let b = container(row![num, container(label).clip(true).width(Length::Fill)].spacing(10).align_y(iced::Alignment::Center))
                .padding([8, 10])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(mix(white(0.035 * h), ca(ACC, 0.1), sl))),
                    border: Border { color: mix(Color::TRANSPARENT, ca(ACC, 0.45), sl), width: 1.0, radius: 12.0.into() },
                    ..Default::default()
                });
            let el: Element<Msg> = if open {
                mouse_area(b)
                    .on_press(Msg::Clip(CMsg::Step(i)))
                    .on_enter(Msg::Hover(id, true))
                    .on_exit(Msg::Hover(id, false))
                    .interaction(mouse::Interaction::Pointer)
                    .into()
            } else {
                b.into()
            };
            items = items.push(container(el).width(Length::FillPortion(if on { 13 } else { 10 })));
        }
        // progress bar under the steps
        let p = cur as f32 / (STEPS.len() - 1) as f32;
        let bar = container(row![
            container(Space::new()).width(Length::FillPortion((p * 1000.0) as u16 + 1)).height(2).style(|_| container::Style { background: Some(grad(1.0)), ..Default::default() }),
            Space::new().width(Length::FillPortion(((1.0 - p) * 1000.0) as u16 + 1)),
        ])
        .height(2)
        .style(|_| crate::bg(col(LINE)));
        container(column![items, bar].spacing(10))
            .padding([10, 10])
            .width(Length::Fill)
            .style(|_| crate::card_style(1.0, 0.0))
            .into()
    }

    /// Wizard bottom bar: Back, a hint and "Next: …", over the scroll at the bottom edge of the window
    pub(crate) fn wz_nav(&self) -> Element<'_, Msg> {
        let cur = self.wz_step();
        let ready = self.picked_n() > 0;
        let back = if cur > 0 { self.ghost_btn(H::St(HV_BACK), t!("← Back").into(), Msg::Clip(CMsg::Step(cur - 1))) } else { Space::new().width(120).into() };
        let hint = if !ready {
            t!("pick at least one moment to continue").to_string()
        } else if cur + 1 == STEPS.len() {
            t!("all set: check it and start").to_string()
        } else {
            t!("step {i} of {n}", i = cur + 1, n = STEPS.len())
        };
        let next: Element<Msg> = if cur + 1 < STEPS.len() {
            self.go_btn(H::St(HV_NEXT), t!("Next: {step} →", step = clipforge_core::i18n::tr(STEPS[cur + 1])), ready, Msg::Clip(CMsg::Step(cur + 1)))
        } else {
            Space::new().width(120).into()
        };
        let bar = row![back, container(text(hint).font(MONO).size(12).color(col(DIM))).center_x(Length::Fill), next]
            .spacing(16)
            .align_y(iced::Alignment::Center);
        container(bar)
            .padding([12, 16])
            .width(Length::Fill)
            .max_width(1260)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba8(19, 19, 24, 0.94))),
                border: Border { color: col(LINE_HI), width: 1.0, radius: 14.0.into() },
                shadow: crate::sh(Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.45), offset: Vector::new(0.0, 10.0), blur_radius: 30.0 }),
                ..Default::default()
            })
            .into()
    }

    pub(crate) fn ghost_btn<'a>(&self, id: H, label: String, msg: Msg) -> Element<'a, Msg> {
        let h = self.hv(id);
        // same size as the main button (go_btn), so they line up side by side
        let b = container(text(label).font(UI_M).size(15).color(mix(col(TEXT), Color::WHITE, h))).padding([11, 22]).style(move |_| container::Style {
            background: Some(Background::Color(white(0.03 + 0.04 * h))),
            border: Border { color: mix(col(LINE_HI), ca(ACC, 0.6), h), width: 1.0, radius: 11.0.into() },
            ..Default::default()
        });
        mouse_area(b).on_press(msg).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into()
    }

    /// Main button (gradient); disabled is grey and can't be pressed
    pub(crate) fn go_btn<'a>(&self, id: H, label: String, on: bool, msg: Msg) -> Element<'a, Msg> {
        let h = if on { self.hv(id) } else { 0.0 };
        let sl = self.sel(id, on);
        let b = container(text(label).font(UI_M).size(15).color(mix(col(DIM), col(INK_DARK), sl))).padding([11, 22]).style(move |_| container::Style {
            background: Some(if sl > 0.02 { grad(sl) } else { Background::Color(white(0.05)) }),
            // the main button glows purple with a thin light rim, so it stands out among same-size neighbors
            border: Border { color: mix(Color::TRANSPARENT, ca(0xd4ccff, 0.55 + 0.3 * h), sl), width: if on { 1.0 } else { 0.0 }, radius: 11.0.into() },
            ..Default::default()
        });
        // iced draws no shadow under a gradient fill, so the glow comes from a solid backing under the button
        let b = container(b).style(move |_| container::Style {
            background: Some(Background::Color(mix(Color::TRANSPARENT, col(0x7462f5), sl))),
            border: Border { radius: 11.0.into(), ..Default::default() },
            shadow: crate::sh(Shadow { color: mix(Color::TRANSPARENT, ca(0x8b78ff, 0.55 + 0.25 * h), sl), offset: Vector::new(0.0, 2.0 + 2.0 * h), blur_radius: 24.0 + 10.0 * h }),
            ..Default::default()
        });
        let m = mouse_area(crate::shift::shift(b, Vector::new(0.0, -h))).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false));
        if on { m.on_press(msg).interaction(mouse::Interaction::Pointer).into() } else { m.into() }
    }

    /// A step that has no screen yet: what's on in it now
    pub(crate) fn step_todo(&self, i: usize) -> Element<'_, Msg> {
        let body = column![
            text(t!("Now: {s}", s = self.step_sum(i))).font(MONO).size(13).color(col(ACC)),
            text(t!("This step gets its own screen soon. Its current settings already go into the render.")).size(14).color(col(DIM)),
        ]
        .spacing(10);
        self.card(clipforge_core::i18n::tr(STEPS[i]), self.step_sum(i), body, Length::Fill)
    }

    /// Render: what goes into the render, by step (click to go back to the step)
    pub(crate) fn render_step(&self) -> Element<'_, Msg> {
        let mut items: Vec<Element<Msg>> = Vec::new();
        for i in 0..STEPS.len() - 1 {
            let id = H::St(HV_STEP + 10 + i as u32);
            let h = self.hv(id);
            let b = container(
                column![
                    text(clipforge_core::i18n::tr(STEPS[i])).font(UI_M).size(14).color(Color::WHITE),
                    text(self.step_sum(i)).font(MONO).size(11).color(col(DIM)),
                    text(t!("change")).font(MONO).size(10.5).color(fade(col(ACC), 0.5 + 0.5 * h)),
                ]
                .spacing(4),
            )
            .padding([12, 14])
            .width(Length::Fill)
            .clip(true)
            .style(move |_| container::Style {
                background: Some(Background::Color(mix(white(0.02), ca(ACC, 0.06), h))),
                border: Border { color: mix(col(LINE), ca(ACC, 0.5), h), width: 1.0, radius: 12.0.into() },
                ..Default::default()
            });
            items.push(mouse_area(b).on_press(Msg::Clip(CMsg::Step(i))).on_enter(Msg::Hover(id, true)).on_exit(Msg::Hover(id, false)).interaction(mouse::Interaction::Pointer).into());
        }
        let review = crate::equal::equal(items, 8.0);
        let body = column![
            review,
            self.render_controls(),
        ]
        .spacing(16);
        self.card(t!("Render"), t!("what goes into the render").into(), body, Length::Fill)
    }

    /// Video step: format, frame rate, blur, encoding, trimming and viewmodel
    pub(crate) fn video_step(&self) -> Element<'_, Msg> {
        let c = &self.clip;
        let r = c.res();
        // left column: format
        let ratios = row(RATIOS.iter().enumerate().map(|(i, a)| self.pill(H::St(HV_RATIO + i as u32), a, c.aspect == *a, Msg::Clip(CMsg::Aspect(a))))).spacing(8);
        let stretch = self.switch(SW_STRETCH, c.stretch, t!("Stretch to 16:9"), t!("Stretched, like in game at 4:3: full screen without black bars"), Msg::Clip(CMsg::Stretch(!c.stretch)));
        let mut left = column![
            sub(t!("aspect ratio"), t!("16:9 for YouTube, 9:16 for TikTok, Shorts and Reels, 1:1 for posts, 4:3 for the stretched \"pro\" format.")),
            column![ratios, self.under(H::Switch(SW_STRETCH), c.aspect == "4:3", stretch)],
        ]
        .spacing(10);
        let keep = self.switch(SW_KEEP, c.merge.keep, t!("Also keep separate clips"), t!("Each clip is saved next to the merged video too"), Msg::Clip(CMsg::Keep(!c.merge.keep)));
        left = left.push(column![
            self.switch(SW_MERGE, c.merge.on, t!("Merge clips into one video"), t!("Several highlights back to back in one video"), Msg::Clip(CMsg::Merge(!c.merge.on))),
            self.under(H::Switch(SW_MERGE), c.merge.on, keep),
        ]);
        let presets = row(RESOLUTIONS.iter().enumerate().filter(|(_, x)| x.1 == c.aspect).map(|(i, x)| {
            self.preset(H::St(HV_RES + i as u32), x.2, format!("{}×{}", x.3, x.4), r.0 == x.0, Msg::Clip(CMsg::Res(x.0)))
        }))
        .spacing(8);
        left = left
            .push(sub(t!("resolution"), t!("Higher means a sharper picture, but longer recording and bigger files.")))
            .push(presets)
            .push(range_field(t!("Target FPS"), c.fps, 30..=240, 30, |v| Msg::Clip(CMsg::Fps(v))))
            .push(range_field("FOV", c.fov, 60..=120, 1, |v| Msg::Clip(CMsg::Fov(v))));

        // right column: blur, encoding, trimming, viewmodel
        let samples = row(BLUR_SAMPLES.iter().enumerate().map(|(i, n)| self.pill(H::St(HV_BLUR + i as u32), blur_label(*n), c.blur_samples == *n, Msg::Clip(CMsg::Samples(*n))))).spacing(8);
        // the same names and numbers as on the CS:GO tab
        let lens = row(crate::csgo_view::BLUR.iter().skip(1).enumerate().map(|(i, (v, name))| self.pill(H::St(HV_LEN + i as u32), clipforge_core::i18n::tr(name), (c.blur_len - v).abs() < 0.05, Msg::Clip(CMsg::Len(*v))))).spacing(8);
        let blur_opts = column![
            row![text(t!("Strength")).size(13.5).color(col(TEXT)), space::horizontal(), text(format!("{:.1}", c.blur_len)).font(MONO_B).size(13).color(col(ACC))],
            lens,
            slider(clip::BLUR_LEN.0..=clip::BLUR_LEN.1, c.blur_len, |v| Msg::Clip(CMsg::Len(v))).step(0.1_f32).height(20).style(slider_style),
            container(text(blur_tip(c)).size(12).color(col(DIM))).padding(iced::Padding::ZERO.bottom(6)),
            row![
                text(t!("Smoothness")).size(13.5).color(col(TEXT)),
                space::horizontal(),
                text(t!("recording {fps} fps", fps = c.fps * c.rec_mult())).font(MONO_B).size(12).color(col(ACC)),
            ],
            samples,
            self.switch(SW_SHORT, c.blur_short, t!("Film shutter 180°"), t!("Half the trail, a sharper image"), Msg::Clip(CMsg::Short(!c.blur_short))),
        ]
        .spacing(8);
        let mut right = column![column![
            self.switch(SW_BLUR, c.blur, "Motion Blur", t!("Blends sub-frames for soft, \"cinematic\" motion"), Msg::Clip(CMsg::Blur(!c.blur))),
            self.under(H::Switch(SW_BLUR), c.blur, blur_opts),
        ]]
        .spacing(10);
        let gpu_hint = match &self.gpu {
            None => t!("Checking graphics card...").to_string(),
            Some(Some(e)) => t!("{gpu} · several times faster than CPU", gpu = ffmpeg::gpu_name(e)),
            Some(None) => t!("No hardware encoder found").to_string(),
        };
        let has_gpu = matches!(self.gpu, Some(Some(_)));
        let gpu_on = c.use_gpu && has_gpu;
        right = right.push(self.switch(SW_GPU, gpu_on, t!("Encode on GPU"), leak(gpu_hint), if has_gpu { Msg::Clip(CMsg::UseGpu(!c.use_gpu)) } else { Msg::Nop }));
        right = right.push(self.switch(SW_TRIM, c.trim, t!("Trim dead time"), t!("Cut dead time around the kills"), Msg::Clip(CMsg::Trim(!c.trim))));
        let a = if c.trim { 1.0 } else { 0.4 };
        right = right.push(
            row![self.num_field(0, t!("before, s"), c.pad.before, a), self.num_field(1, t!("after, s"), c.pad.after, a)].spacing(10),
        );
        right = right.push(self.switch(
            SW_GAPS,
            c.cut_gaps,
            t!("Cut the running between kills"),
            leak(t!("A gap longer than {s} s fast-forwards closer to the next kill", s = GAP.0)),
            Msg::Clip(CMsg::Gaps(!c.cut_gaps)),
        ));
        right = right
            .push(sub("viewmodel", t!("Weapon position in hand: the model's field of view and the X, Y, Z offset, like the viewmodel settings in game.")))
            .push(
                row![
                    self.num_field(2, "fov", c.vm.fov, 1.0),
                    self.num_field(3, "x", c.vm.x, 1.0),
                    self.num_field(4, "y", c.vm.y, 1.0),
                    self.num_field(5, "z", c.vm.z, 1.0),
                ]
                .spacing(10),
            );

        let cols = crate::equal::equal(vec![left.into(), right.into()], 32.0);
        self.card(t!("Video"), self.step_sum(1), cols, Length::Fill)
    }

    pub(crate) fn fx_switch<'a>(&self, flag: FxFlag, label: &'a str, hint: &'a str) -> Element<'a, Msg> {
        let on = flag.get(&self.clip.fx);
        self.switch(flag.sw(), on, label, hint, Msg::Clip(CMsg::Fx(flag, !on)))
    }

    /// Effects step: recording graphics, effects over the clip, the game HUD
    pub(crate) fn effects_step(&self) -> Element<'_, Msg> {
        let fx = &self.clip.fx;
        let gfx = gfx_of(fx);
        let cards: Vec<Element<Msg>> = GFX
            .iter()
            .enumerate()
            .map(|(i, (id, name, sub_t, badge))| {
                let on = gfx == *id;
                let hid = H::St(HV_GFX + i as u32);
                let h = if on { 0.0 } else { self.hv(hid) };
                let sl = self.sel(hid, on);
                let mut title = row![text(clipforge_core::i18n::tr(name)).font(UI_M).size(14.5).color(mix(mix(col(TEXT), Color::WHITE, h), Color::WHITE, sl))].spacing(8).align_y(iced::Alignment::Center);
                if !badge.is_empty() {
                    title = title.push(container(text(*badge).font(MONO_B).size(9.5).color(col(INK_DARK))).padding([1, 5]).style(|_| container::Style {
                        background: Some(grad(1.0)),
                        border: Border { radius: 4.0.into(), ..Default::default() },
                        ..Default::default()
                    }));
                }
                let b = container(column![title, text(clipforge_core::i18n::tr(sub_t)).size(12).color(col(DIM))].spacing(4)).padding([12, 14]).width(Length::Fill).style(move |_| container::Style {
                    background: Some(Background::Color(mix(white(0.02 + 0.03 * h), ca(ACC, 0.1), sl))),
                    border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 12.0.into() },
                    shadow: crate::sh(Shadow { color: mix(Color::TRANSPARENT, ca(0x7c6cff, 0.25), sl), offset: Vector::ZERO, blur_radius: 14.0 }),
                    ..Default::default()
                });
                mouse_area(b).on_press(Msg::Clip(CMsg::Gfx(id))).on_enter(Msg::Hover(hid, true)).on_exit(Msg::Hover(hid, false)).interaction(mouse::Interaction::Pointer).into()
            })
            .collect();
        let gi = GFX.iter().position(|g| g.0 == gfx).unwrap_or(0);
        let gfx_block = column![
            sub(t!("graphics"), t!("How the game itself looks in the recording. Point at New light to see it move. Max quality records through ReShade, which downloads on the first render (~10 MB).")),
            self.peek_over(crate::equal::equal(cards, 8.0), vec![None, Some((crate::style_peek::REAL_LIGHT, t!("New light"), t!("On the left of the line it's as in the game, on the right the new light"))), None, None]),
            text(clipforge_core::i18n::tr(GFX_HELP[gi])).size(12.5).color(col(DIM)),
            self.under(H::Switch(252), gfx == "light", self.peek_over(
                row![self.fx_switch(FxFlag::Rain, t!("After rain"), t!("Wet floors and puddles with reflections under the open sky, dry under roofs"))],
                vec![Some((crate::style_peek::AFTER_RAIN, t!("After rain"), t!("On the left of the line it's dry, on the right it has rained")))],
            )),
            self.under(H::Switch(251), gfx == "ultra", self.ultra_panel()),
        ]
        .spacing(10);

        let colors = row(FLASH_COLORS.iter().enumerate().map(|(i, (id, name, c))| {
                let on = fx.flash_color == *id;
                let hid = H::St(HV_FLASH + i as u32);
                let h = if on { 0.0 } else { self.hv(hid) };
                let sl = self.sel(hid, on);
                let dot_c = col(*c);
                let dot = container(Space::new()).width(10).height(10).style(move |_| container::Style {
                    background: Some(Background::Color(dot_c)),
                    border: Border { radius: 5.0.into(), ..Default::default() },
                    shadow: crate::sh(Shadow { color: fade(dot_c, 0.7), offset: Vector::ZERO, blur_radius: 6.0 }),
                    ..Default::default()
                });
                let b = container(row![dot, text(clipforge_core::i18n::tr(name)).font(MONO_B).size(12).color(mix(mix(col(DIM), col(TEXT), h), col(ACC), sl))].spacing(8).align_y(iced::Alignment::Center))
                    .padding([7, 12])
                    .style(move |_| container::Style {
                        background: Some(Background::Color(mix(white(0.02 + 0.04 * h), ca(ACC, 0.1), sl))),
                        border: Border { color: mix(mix(col(LINE_HI), col(0x44444f), h), ca(ACC, 0.7), sl), width: 1.0, radius: 9.0.into() },
                        ..Default::default()
                    });
                mouse_area(b).on_press(Msg::Clip(CMsg::Flash(id))).on_enter(Msg::Hover(hid, true)).on_exit(Msg::Hover(hid, false)).interaction(mouse::Interaction::Pointer).into()
            }))
            .spacing(8);
        let flash = column![
            self.fx_switch(FxFlag::KillFlash, t!("Kill flash"), t!("A soft glow over the frame on every kill")),
            self.under(H::Switch(FxFlag::KillFlash.sw()), fx.kill_flash, colors),
        ];
        let left = column![
            self.fx_switch(FxFlag::Slowmo, t!("Slow motion on kills"), t!("Speed up → slow down → speed up around every kill")),
            self.fx_switch(FxFlag::Damage, t!("Damage numbers"), t!("Pop up next to the crosshair, headshots in yellow")),
            flash,
        ]
        .spacing(10);
        let right = column![
            self.fx_switch(FxFlag::HsZoom, t!("Headshot zoom"), t!("The shot punches in on the target for half a second on a headshot kill")),
            self.fx_switch(FxFlag::Xray, "X-ray", t!("Player outlines through walls · spec_show_xray")),
            self.fx_switch(FxFlag::HideDemoUi, t!("Hide demo panel"), t!("Close demoui before recording")),
        ]
        .spacing(10);
        let toggles = crate::equal::equal(vec![left.into(), right.into()], 32.0);

        let hud: Element<Msg> = if fx.pixel_parts().hud { crate::pixel_view::hud_note(self.hud_jump.glow(self.now)) } else { column![self.hud_cards(), text(self.hud_help()).size(12.5).color(col(DIM))].spacing(10).into() };
        let hud_block = column![
            sub(t!("HUD in the video"), t!("What is on the screen in the video. Point at a picture to see it bigger.")),
            hud,
            self.nick_switch(),
            self.fx_switch(FxFlag::Keys, t!("Keys and speed"), t!("WASD, mouse and player speed on the left of the screen, so counter-strafing shows")),
        ]
        .spacing(10);

        let body = column![gfx_block, sep(), toggles, sep(), container(hud_block).id(crate::hud_view::HUD_ID)].spacing(18);
        column![self.look_cards(), self.card(t!("Effects"), self.step_sum(2), body, Length::Fill)].spacing(16).into()
    }

    /// Camera step: replays from the victims' eyes
    pub(crate) fn camera_step(&self) -> Element<'_, Msg> {
        let fx = &self.clip.fx;
        let opts = column![
            self.fx_switch(FxFlag::ReplayMark, t!("REC overlay on replay"), t!("Camera frame, blinking REC and VICTIM POV")),
            self.fx_switch(FxFlag::ReplayVoice, t!("Voice chat during replay"), t!("Off: the replay has game sound only")),
        ]
        .spacing(10);
        let c = column![
            self.fx_switch(FxFlag::CamVictim, t!("Victim POV replay"), t!("After the clip, every kill from its victim's eyes, ~2 s per kill")),
            self.under(H::Switch(FxFlag::CamVictim.sw()), fx.cam_victim, opts),
        ];
        self.card(t!("Camera"), self.step_sum(3), c, Length::Fill)
    }

    /// Sound step: music, voice chat and the post-round reaction
    pub(crate) fn sound_step(&self) -> Element<'_, Msg> {
        let c = &self.clip;
        let voices = row(VOICE_MODES.iter().enumerate().map(|(i, (id, name))| self.pill(H::St(HV_VOICE + i as u32), clipforge_core::i18n::tr(name), c.voice == *id, Msg::Clip(CMsg::Voice(id))))).spacing(8);
        let tail = column![
            self.switch(
                FxFlag::VoiceTail.sw(),
                c.fx.voice_tail,
                t!("Post-round reaction"),
                leak(t!("Ace, clutch, last kill of the round: {s} s at spawn at the end, the camera slowly circles the player and voice chat is audible", s = c.tail_secs)),
                Msg::Clip(CMsg::Fx(FxFlag::VoiceTail, !c.fx.voice_tail)),
            ),
            self.under(
                H::Switch(FxFlag::VoiceTail.sw()),
                c.fx.voice_tail,
                range_field(t!("Time at spawn, s"), c.tail_secs, clip::TAIL_SECS.0..=clip::TAIL_SECS.1, 1, |v| Msg::Clip(CMsg::Tail(v))),
            ),
        ];
        // drawn by the game itself, and only in the HUD of a player
        let game_hud = c.fx.hud_mode() == "game";
        let live = self.ease((2, H::Switch(FxFlag::VoiceHud.sw())), game_hud, 0.25);
        let (hint, pick) = if game_hud {
            (t!("Bottom left, as in CS2 itself: avatar and name while somebody talks"), None)
        } else {
            (t!("Works only with the \"As in game\" HUD"), Some(self.pill(H::St(HV_PICK_HUD), t!("Pick the HUD"), false, Msg::Clip(CMsg::FindHud))))
        };
        let plates = self.switch_live(FxFlag::VoiceHud.sw(), c.fx.voice_hud, t!("Show who is talking"), hint, live, pick, Msg::Clip(CMsg::Fx(FxFlag::VoiceHud, !c.fx.voice_hud)));
        let body = column![
            sub(t!("voice chat"), t!("Whose voices from the demo go into the clip audio: nobody, everyone, only your team or only the enemies.")),
            column![voices, self.under(H::Switch(250), c.voice != "none", column![plates, tail])],
        ]
        .spacing(10);
        column![self.music_card(), self.card(t!("Voices"), voice_sum(&c.voice).into(), body, Length::Fill)].spacing(16).into()
    }

    fn num_field<'a>(&'a self, k: u8, label: &'a str, v: f64, a: f32) -> Element<'a, Msg> {
        let shown = self.nums.get(&k).cloned().unwrap_or_else(|| fmt_num(v));
        column![
            text(label).font(MONO).size(11).color(fade(col(DIM), a)),
            text_input("", &shown).on_input(move |s| Msg::Clip(CMsg::Num(k, s))).font(MONO).size(13).padding([8, 10]).style(move |_, st| {
                let focus = matches!(st, text_input::Status::Focused { .. });
                text_input::Style {
                    background: Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.25)),
                    border: Border { color: if focus { ca(ACC, 0.7) } else { col(LINE_HI) }, width: 1.0, radius: 9.0.into() },
                    icon: col(DIM),
                    placeholder: fade(col(DIM), 0.5),
                    value: fade(col(TEXT), a),
                    selection: ca(ACC, 0.35),
                }
            }),
        ]
        .spacing(5)
        .width(Length::Fill)
        .into()
    }
}

/// Switch labels must live as long as the view, so the string is leaked for good.
/// There are few of them and they're short (only the GPU one changes), so the leak is tiny.
pub(crate) fn leak(s: String) -> &'static str {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
    let mut g = CACHE.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if let Some(v) = m.get(&s) {
        return v;
    }
    let v: &'static str = Box::leak(s.clone().into_boxed_str());
    m.insert(s, v);
    v
}

fn voice_sum(voice: &str) -> &'static str {
    match voice {
        "all" => t!("voices: all"),
        "team" => t!("voices: teammates"),
        "enemy" => t!("voices: enemies"),
        _ => t!("game audio"),
    }
}

/// Advice for the strength that is chosen
fn blur_tip(c: &clip::ClipSettings) -> String {
    let mut s = if c.blur_short {
        t!("The 180° shutter below cuts the trail in half: {a} turns into {b}. For a strong blur turn it off.", a = format!("{:.1}", c.blur_len), b = format!("{:.2}", c.blur_real()).trim_end_matches('0').trim_end_matches('.'))
    } else if c.blur_len >= 1.5 {
        t!("Leave the 180° shutter below off: it cuts the trail in half, and a strong blur turns into a normal one.").to_string()
    } else {
        t!("How long the trail behind motion is.").to_string()
    };
    if c.blur_real() >= 1.5 && c.fps * c.rec_mult() < 720 && c.blur_samples < 12 {
        s = format!("{s} {}", t!("On quick turns the trail may fall apart into separate pictures: choose a higher smoothness."));
    }
    s
}

fn blur_label(n: u32) -> &'static str {
    match n {
        3 => "3×",
        6 => "6×",
        _ => "12×",
    }
}

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v}") }
}

pub(crate) fn sep<'a>() -> Element<'a, Msg> {
    container(Space::new()).width(Length::Fill).height(1).style(|_| crate::bg(col(LINE))).into()
}

/// Column subheading with a small hint under it
pub(crate) fn sub<'a>(t: &'a str, hint: &'a str) -> Element<'a, Msg> {
    column![text(t.to_uppercase()).font(MONO).size(10.5).color(col(DIM)), text(hint).size(12).color(fade(col(DIM), 0.75))].spacing(3).into()
}

pub(crate) fn slider_style(_: &iced::Theme, st: slider::Status) -> slider::Style {
    let hot = !matches!(st, slider::Status::Active);
    slider::Style {
        rail: slider::Rail { backgrounds: (Background::Color(col(ACC)), Background::Color(col(LINE_HI))), width: 4.0, border: Border { radius: 2.0.into(), ..Default::default() } },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: if hot { 8.0 } else { 7.0 } },
            background: Background::Color(Color::WHITE),
            border_width: 3.0,
            border_color: col(ACC),
        },
    }
}

pub(crate) fn field_style(_: &iced::Theme, st: text_input::Status) -> text_input::Style {
    let focus = matches!(st, text_input::Status::Focused { .. });
    text_input::Style {
        background: Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.25)),
        border: Border { color: if focus { ca(ACC, 0.7) } else { col(LINE_HI) }, width: 1.0, radius: 9.0.into() },
        icon: col(DIM),
        placeholder: fade(col(DIM), 0.5),
        value: col(TEXT),
        selection: ca(ACC, 0.35),
    }
}

/// Slider with a label and a value
fn range_field<'a>(label: &'a str, v: u32, range: std::ops::RangeInclusive<u32>, step: u32, on: impl Fn(u32) -> Msg + 'a) -> Element<'a, Msg> {
    let (lo, hi) = (*range.start(), *range.end());
    let s = slider(range, v, on).step(step).height(20).style(slider_style);
    column![
        row![text(label).size(13.5).color(col(TEXT)), space::horizontal(), text(v.to_string()).font(MONO_B).size(13).color(col(ACC))],
        s,
        row![text(lo.to_string()).font(MONO).size(10.5).color(col(DIM)), space::horizontal(), text(hi.to_string()).font(MONO).size(10.5).color(col(DIM))],
    ]
    .spacing(4)
    .into()
}
