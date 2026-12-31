// Frames for "FragLight HUD" and "Keys and speed", drawn with tiny-skia. Stratum2 font
// if installed, otherwise Bahnschrift. Frames go to hud_N next to the recording and render.rs overlays
// them with ffmpeg using hud.ffconcat.
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use tiny_skia::{
    BlendMode, Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, Path as SkPath, PathBuilder, Pixmap, PixmapPaint, Point, Rect,
    Shader, SpreadMode, Stroke, StrokeDash, Transform,
};

const TICKRATE: f64 = 64.0;

// ---------- font ----------

struct Font {
    data: &'static [u8],
}

fn font() -> &'static Font {
    static F: OnceLock<Font> = OnceLock::new();
    F.get_or_init(|| {
        let mut dirs = vec![std::path::PathBuf::from(r"C:\Windows\Fonts")];
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(std::path::PathBuf::from(l).join(r"Microsoft\Windows\Fonts"));
        }
    // Stratum2 is the CS2 HUD font; prefer the bold one
        let mut found: Option<std::path::PathBuf> = None;
        for d in &dirs {
            if let Ok(rd) = std::fs::read_dir(d) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().to_lowercase();
                    if n.contains("stratum2") && (n.ends_with(".ttf") || n.ends_with(".otf")) {
                        if found.is_none() || n.contains("bold") {
                            found = Some(e.path());
                        }
                    }
                }
            }
        }
        let path = found.unwrap_or_else(|| {
            let b = dirs[0].join("bahnschrift.ttf");
            if b.exists() { b } else { dirs[0].join("arialbd.ttf") }
        });
        let data = std::fs::read(&path).unwrap_or_default();
        Font { data: Box::leak(data.into_boxed_slice()) }
    })
}

fn face(data: &'static [u8], weight: f32) -> Option<ttf_parser::Face<'static>> {
    let mut f = ttf_parser::Face::parse(data, 0).ok()?;
    if f.is_variable() {
        let _ = f.set_variation(ttf_parser::Tag::from_bytes(b"wght"), weight);
    }
    Some(f)
}

struct Outline {
    pb: PathBuilder,
    x: f32,
    y: f32,
    s: f32,
}
impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(self.x + x * self.s, self.y - y * self.s);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(self.x + x * self.s, self.y - y * self.s);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.pb.quad_to(self.x + x1 * self.s, self.y - y1 * self.s, self.x + x * self.s, self.y - y * self.s);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.pb.cubic_to(self.x + x1 * self.s, self.y - y1 * self.s, self.x + x2 * self.s, self.y - y2 * self.s, self.x + x * self.s, self.y - y * self.s);
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

// ---------- a canvas that behaves like canvas 2D ----------

#[derive(Clone)]
pub(crate) enum Fill {
    Solid(Color),
    Linear(f32, f32, f32, f32, Vec<(f32, Color)>),
    /// center and radius
    Radial(f32, f32, f32, Vec<(f32, Color)>),
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq)]
enum Base {
    Alphabetic,
    Middle,
}

#[derive(Clone)]
pub(crate) struct State {
    /// None means the HUD font (Stratum2 / Bahnschrift)
    pub(crate) family: Option<&'static [u8]>,
    /// letter spacing, px (letterSpacing)
    pub(crate) spacing: f32,
    pub(crate) fill: Fill,
    pub(crate) stroke: Fill,
    pub(crate) line_width: f32,
    round: bool,
    dash: Option<Vec<f32>>,
    pub(crate) shadow: Color,
    blur: f32,
    alpha: f32,
    weight: f32,
    size: f32,
    pub(crate) align: Align,
    base: Base,
    clip: Option<Mask>,
    erase: bool,
}

pub(crate) struct Ctx {
    pub(crate) pm: Pixmap,
    pub(crate) st: State,
    stack: Vec<State>,
}

pub(crate) fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::from_rgba8(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}
pub(crate) fn hex(h: u32) -> Color {
    rgba((h >> 16) as u8, (h >> 8) as u8, h as u8, 1.0)
}
pub(crate) fn with_alpha(c: Color, a: f32) -> Color {
    let mut c = c;
    c.set_alpha((c.alpha() * a).clamp(0.0, 1.0));
    c
}

impl Ctx {
    pub(crate) fn new(w: u32, h: u32) -> Option<Ctx> {
        Some(Ctx {
            pm: Pixmap::new(w, h)?,
            st: State {
                family: None,
                spacing: 0.0,
                fill: Fill::Solid(Color::BLACK),
                stroke: Fill::Solid(Color::BLACK),
                line_width: 1.0,
                round: false,
                dash: None,
                shadow: Color::TRANSPARENT,
                blur: 0.0,
                alpha: 1.0,
                weight: 700.0,
                size: 10.0,
                align: Align::Left,
                base: Base::Alphabetic,
                clip: None,
                erase: false,
            },
            stack: Vec::new(),
        })
    }
    fn w(&self) -> f32 {
        self.pm.width() as f32
    }
    fn h(&self) -> f32 {
        self.pm.height() as f32
    }
    pub(crate) fn save(&mut self) {
        self.stack.push(self.st.clone());
    }
    pub(crate) fn restore(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.st = s;
        }
    }
    fn clear(&mut self) {
        self.pm.fill(Color::TRANSPARENT);
    }
    pub(crate) fn fill_color(&mut self, c: Color) {
        self.st.fill = Fill::Solid(c);
    }
    pub(crate) fn stroke_color(&mut self, c: Color) {
        self.st.stroke = Fill::Solid(c);
    }
    pub(crate) fn shadow(&mut self, c: Color, blur: f32) {
        self.st.shadow = c;
        self.st.blur = blur;
    }
    pub(crate) fn font(&mut self, weight: f32, size: f32) {
        self.st.weight = weight;
        self.st.size = size;
    }
    fn clip_path(&mut self, p: &SkPath) {
        let mut m = Mask::new(self.pm.width(), self.pm.height()).unwrap();
        m.fill_path(p, FillRule::Winding, true, Transform::identity());
        if let Some(old) = &self.st.clip {
            // intersect with the previous clip
            let a = old.data();
            for (v, o) in m.data_mut().iter_mut().zip(a) {
                *v = ((*v as u16 * *o as u16) / 255) as u8;
            }
        }
        self.st.clip = Some(m);
    }

    fn paint(&self, f: &Fill) -> Paint<'static> {
        let mut p = Paint { anti_alias: true, ..Paint::default() };
        p.shader = match f {
            Fill::Solid(c) => Shader::SolidColor(with_alpha(*c, self.st.alpha)),
            Fill::Linear(x0, y0, x1, y1, stops) => LinearGradient::new(
                Point::from_xy(*x0, *y0),
                Point::from_xy(*x1, *y1),
                stops.iter().map(|(o, c)| GradientStop::new(*o, with_alpha(*c, self.st.alpha))).collect(),
                SpreadMode::Pad,
                Transform::identity(),
            )
            .unwrap_or(Shader::SolidColor(Color::TRANSPARENT)),
            Fill::Radial(x, y, r, stops) => tiny_skia::RadialGradient::new(
                Point::from_xy(*x, *y),
                Point::from_xy(*x, *y),
                *r,
                stops.iter().map(|(o, c)| GradientStop::new(*o, with_alpha(*c, self.st.alpha))).collect(),
                SpreadMode::Pad,
                Transform::identity(),
            )
            .unwrap_or(Shader::SolidColor(Color::TRANSPARENT)),
        };
        if self.st.erase {
            p.blend_mode = BlendMode::DestinationOut;
        }
        p
    }

    fn stroke_style(&self) -> Stroke {
        Stroke {
            width: self.st.line_width,
            line_cap: if self.st.round { LineCap::Round } else { LineCap::Butt },
            line_join: if self.st.round { LineJoin::Round } else { LineJoin::Miter },
            dash: self.st.dash.as_ref().and_then(|d| StrokeDash::new(d.clone(), 0.0)),
            ..Stroke::default()
        }
    }

    /// Canvas-style shadow: a blurred copy of the shape in the shadow color under the shape itself
    fn draw_shadow(&mut self, path: &SkPath, stroke: Option<&Stroke>, src_alpha: f32) {
        if self.st.blur <= 0.0 || self.st.shadow.alpha() <= 0.0 || self.st.erase {
            return;
        }
        let pad = self.st.line_width + self.st.blur * 1.5 + 2.0;
        let b = path.bounds();
        let (x0, y0) = ((b.left() - pad).floor().max(0.0), (b.top() - pad).floor().max(0.0));
        let (x1, y1) = ((b.right() + pad).ceil().min(self.w()), (b.bottom() + pad).ceil().min(self.h()));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let Some(mut tmp) = Pixmap::new((x1 - x0) as u32, (y1 - y0) as u32) else { return };
        let mut p = Paint { anti_alias: true, ..Paint::default() };
        p.set_color(with_alpha(self.st.shadow, self.st.alpha * src_alpha));
        let t = Transform::from_translate(-x0, -y0);
        match stroke {
            Some(s) => tmp.stroke_path(path, &p, s, t, None),
            None => tmp.fill_path(path, &p, FillRule::Winding, t, None),
        }
        blur(&mut tmp, self.st.blur / 2.0);
        let clip = self.st.clip.clone();
        self.pm.draw_pixmap(x0 as i32, y0 as i32, tmp.as_ref(), &PixmapPaint::default(), Transform::identity(), clip.as_ref());
    }

    fn src_alpha(f: &Fill) -> f32 {
        match f {
            Fill::Solid(c) => c.alpha(),
            Fill::Linear(..) | Fill::Radial(..) => 1.0,
        }
    }

    pub(crate) fn fill_path(&mut self, p: &SkPath) {
        let fill = self.st.fill.clone();
        self.draw_shadow(p, None, Self::src_alpha(&fill));
        let paint = self.paint(&fill);
        let clip = self.st.clip.clone();
        self.pm.fill_path(p, &paint, FillRule::Winding, Transform::identity(), clip.as_ref());
    }

    pub(crate) fn stroke_path(&mut self, p: &SkPath) {
        let s = self.stroke_style();
        let fill = self.st.stroke.clone();
        self.draw_shadow(p, Some(&s), Self::src_alpha(&fill));
        let paint = self.paint(&fill);
        let clip = self.st.clip.clone();
        self.pm.stroke_path(p, &paint, &s, Transform::identity(), clip.as_ref());
    }

    pub(crate) fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if let Some(r) = Rect::from_xywh(x, y, w.max(0.01), h.max(0.01)) {
            self.fill_path(&PathBuilder::from_rect(r));
        }
    }

    pub(crate) fn measure(&self, s: &str) -> f32 {
        let Some(f) = face(self.st.family.unwrap_or(font().data), self.st.weight) else { return 0.0 };
        let k = self.st.size / f.units_per_em() as f32;
        s.chars().map(|c| f.glyph_index(c).and_then(|g| f.glyph_hor_advance(g)).unwrap_or(0) as f32 * k + self.st.spacing).sum()
    }

    pub(crate) fn fill_text(&mut self, s: &str, x: f32, y: f32) {
        let Some(f) = face(self.st.family.unwrap_or(font().data), self.st.weight) else { return };
        let k = self.st.size / f.units_per_em() as f32;
        let w = self.measure(s);
        let mut cx = match self.st.align {
            Align::Left => x,
            Align::Center => x - w / 2.0,
            Align::Right => x - w,
        };
        let base = match self.st.base {
            Base::Alphabetic => y,
        // middle of the em square, like textBaseline = middle
            Base::Middle => y + (f.ascender() as f32 + f.descender() as f32) / 2.0 * k,
        };
        let mut o = Outline { pb: PathBuilder::new(), x: 0.0, y: base, s: k };
        for c in s.chars() {
            let Some(g) = f.glyph_index(c) else { continue };
            o.x = cx;
            f.outline_glyph(g, &mut o);
            cx += f.glyph_hor_advance(g).unwrap_or(0) as f32 * k + self.st.spacing;
        }
        if let Some(p) = o.pb.finish() {
            self.fill_path(&p);
        }
    }
}

/// Blur: three box filter passes ≈ gaussian with sigma s (like canvas shadowBlur / 2)
fn blur(pm: &mut Pixmap, s: f32) {
    let r = ((s * s * 4.0 + 1.0).sqrt() / 2.0).round().max(1.0) as usize;
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    let data = pm.data_mut();
    let mut tmp = vec![0u8; data.len()];
    for _ in 0..3 {
        box_pass(data, &mut tmp, w, h, r, true);
        box_pass(&tmp, data, w, h, r, false);
    }
}

fn box_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, horiz: bool) {
    let (n, lines) = if horiz { (w, h) } else { (h, w) };
    let idx = |line: usize, i: usize| if horiz { (line * w + i) * 4 } else { (i * w + line) * 4 };
    let div = (2 * r + 1) as u32;
    for line in 0..lines {
        for ch in 0..4 {
            let mut acc: u32 = 0;
            for i in 0..=r.min(n.saturating_sub(1)) {
                acc += src[idx(line, i) + ch] as u32;
            }
            for i in 0..n {
                dst[idx(line, i) + ch] = (acc / div) as u8;
                if i + r + 1 < n {
                    acc += src[idx(line, i + r + 1) + ch] as u32;
                }
                if i >= r {
                    acc -= src[idx(line, i - r) + ch] as u32;
                }
            }
        }
    }
}

// ---------- shapes ----------

const KAPPA: f32 = 0.552_284_8;

pub(crate) fn round_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> SkPath {
    let r = r.min(w / 2.0).min(h / 2.0);
    let c = r * (1.0 - KAPPA);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - c, y, x + w, y + c, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - c, x + w - c, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + c, y + h, x, y + h - c, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + c, x + c, y, x + r, y);
    pb.close();
    pb.finish().unwrap_or_else(|| PathBuilder::from_rect(Rect::from_xywh(x, y, w.max(1.0), h.max(1.0)).unwrap()))
}

pub(crate) fn circle(x: f32, y: f32, r: f32) -> Option<SkPath> {
    PathBuilder::from_circle(x, y, r)
}

pub(crate) fn line(x0: f32, y0: f32, x1: f32, y1: f32) -> Option<SkPath> {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    pb.finish()
}

// ---------- "match" HUD ----------

const WHITE: u32 = 0xf2f2f2;
const LOW: u32 = 0xff4040;
const CT: u32 = 0x8fb6ea;
const TT: u32 = 0xe6c271;

fn re(words: &[&str], w: &str) -> bool {
    let l = w.to_lowercase();
    words.iter().any(|x| l.contains(x))
}
const KNIFE: &[&str] = &["knife", "bayonet", "karambit", "dagger", "bowie", "falchion", "talon", "ursus", "navaja", "stiletto", "kukri", "skeleton", "nomad", "survival", "paracord", "gut", "flip", "huntsman", "butterfly", "zeus"];
const NADE: &[&str] = &["grenade", "flashbang", "molotov", "incendiary", "decoy"];
const PISTOL: &[&str] = &["glock", "usp", "p2000", "p250", "five-seven", "tec-9", "cz75", "berettas", "desert eagle", "r8"];

fn slot_of(w: &str) -> u8 {
    if w.to_lowercase().contains("c4") {
        4
    } else if re(NADE, w) {
        3
    } else if re(KNIFE, w) {
        2
    } else if re(PISTOL, w) {
        1
    } else {
        0
    }
}

fn n(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

fn cross(c: &mut Ctx, x: f32, y: f32, r: f32) {
    let t = r * 0.36;
    let mut pb = PathBuilder::new();
    pb.push_rect(Rect::from_xywh(x - t, y - r, t * 2.0, r * 2.0).unwrap());
    pb.push_rect(Rect::from_xywh(x - r, y - t, r * 2.0, t * 2.0).unwrap());
    if let Some(p) = pb.finish() {
        c.fill_path(&p);
    }
}

fn shield(c: &mut Ctx, x: f32, y: f32, r: f32, helmet: bool) {
    let mut pb = PathBuilder::new();
    pb.move_to(x, y - r);
    pb.line_to(x + r * 0.85, y - r * 0.62);
    pb.quad_to(x + r * 0.8, y + r * 0.55, x, y + r);
    pb.quad_to(x - r * 0.8, y + r * 0.55, x - r * 0.85, y - r * 0.62);
    pb.close();
    if let Some(p) = pb.finish() {
        c.fill_path(&p);
    }
    if helmet {
    // helmet: a helmet-shaped cutout on the shield
        c.save();
        c.st.erase = true;
        let (cx, cy, rr) = (x, y + r * 0.25, r * 0.42);
        let k = rr * KAPPA;
        let mut pb = PathBuilder::new();
        pb.move_to(cx - rr, cy);
        pb.cubic_to(cx - rr, cy - k, cx - k, cy - rr, cx, cy - rr);
        pb.cubic_to(cx + k, cy - rr, cx + rr, cy - k, cx + rr, cy);
        pb.close();
        if let Some(p) = pb.finish() {
            c.fill_path(&p);
        }
        c.restore();
    }
}

fn bullets(c: &mut Ctx, x: f32, y: f32, h: f32) {
    let w = h * 0.22;
    let mut pb = PathBuilder::new();
    for i in 0..3 {
        let bx = x + i as f32 * w * 1.6;
        pb.move_to(bx, y + h / 2.0);
        pb.line_to(bx, y - h * 0.15);
        pb.quad_to(bx + w / 2.0, y - h / 2.0 - w * 0.4, bx + w, y - h * 0.15);
        pb.line_to(bx + w, y + h / 2.0);
        pb.close();
    }
    if let Some(p) = pb.finish() {
        c.fill_path(&p);
    }
}

fn bar(c: &mut Ctx, x: f32, y: f32, w: f32, h: f32, frac: f32, color: Color) {
    c.fill_color(rgba(255, 255, 255, 0.18));
    c.fill_rect(x, y, w, h);
    c.fill_color(color);
    c.fill_rect(x, y, w * frac.clamp(0.0, 1.0), h);
}

fn clock(sec: i64) -> String {
    format!("{}:{:02}", sec / 60, sec % 60)
}

fn draw_top(c: &mut Ctx, top: &Value, w: f32, k: f32) {
    let (y, h) = (14.0 * k, 46.0 * k);
    let (cw, sw) = (104.0 * k, 62.0 * k);
    let cx = w / 2.0;
    c.save();
    c.st.blur = 0.0;
    c.st.align = Align::Center;
    c.st.base = Base::Middle;
    let total = cw + sw * 2.0;
    let (gx0, gx1) = (cx - total / 2.0 - 90.0 * k, cx + total / 2.0 + 90.0 * k);
    c.st.fill = Fill::Linear(gx0, 0.0, gx1, 0.0, vec![(0.0, rgba(0, 0, 0, 0.0)), (0.22, rgba(0, 0, 0, 0.5)), (0.78, rgba(0, 0, 0, 0.5)), (1.0, rgba(0, 0, 0, 0.0))]);
    c.fill_rect(gx0, y, total + 180.0 * k, h);
    c.fill_color(rgba(10, 12, 16, 0.72));
    c.fill_rect(cx - cw / 2.0, y, cw, h);

    let side = n(&top["side"]) as i64;
    let score = |c: &mut Ctx, val: &Value, color: u32, x: f32, mine: bool| {
        c.fill_color(hex(color));
        c.font(700.0, 34.0 * k);
        c.fill_text(&(n(val) as i64).to_string(), x, y + h / 2.0 + 2.0 * k);
        if mine {
            c.fill_rect(x - 16.0 * k, y + h - 3.0 * k, 32.0 * k, 3.0 * k);
        }
    };
    score(c, &top["ct"], CT, cx - cw / 2.0 - sw / 2.0, side == 3);
    score(c, &top["t"], TT, cx + cw / 2.0 + sw / 2.0, side == 2);

    let has_time = !top["time"].is_null();
    if has_time {
        let t = n(&top["time"]) as i64;
        let bomb = top["bomb"].as_bool().unwrap_or(false);
        c.fill_color(hex(if bomb || t <= 10 { LOW } else { WHITE }));
        c.font(700.0, 25.0 * k);
        let s = if bomb { format!("● {}", clock(t)) } else { clock(t) };
        c.fill_text(&s, cx, y + h / 2.0 - 5.0 * k);
    }
    c.fill_color(rgba(242, 242, 242, 0.55));
    c.font(600.0, 12.0 * k);
    c.fill_text(&format!("ROUND {}", n(&top["round"]) as i64), cx, y + h - if has_time { 9.0 } else { 23.0 } * k);

    let pip = |c: &mut Ctx, count: i64, alive: i64, color: u32, x0: f32, dir: f32| {
        let (pw, ph, gap) = (7.0 * k, 22.0 * k, 5.0 * k);
        for i in 0..count {
            c.fill_color(if i < alive { hex(color) } else { rgba(242, 242, 242, 0.16) });
            let x = x0 + dir * (i as f32 * (pw + gap)) - if dir < 0.0 { pw } else { 0.0 };
            c.fill_rect(x, y + (h - ph) / 2.0, pw, ph);
        }
    };
    let or5 = |v: &Value| if n(v) > 0.0 { n(v) as i64 } else { 5 };
    pip(c, or5(&top["ctN"]), n(&top["ctAlive"]) as i64, CT, cx - cw / 2.0 - sw - 6.0 * k, -1.0);
    pip(c, or5(&top["tN"]), n(&top["tAlive"]) as i64, TT, cx + cw / 2.0 + sw + 6.0 * k, 1.0);
    c.restore();
}

fn draw_hud(c: &mut Ctx, s: &Value) {
    let (w, h) = (c.w(), c.h());
    let k = w.min(h) / 1080.0;
    if s["top"].is_object() {
        draw_top(c, &s["top"], w, k);
    }
    let hp = n(&s["hp"]) as i64;
    if hp <= 0 {
        return;
    }
    let pad = 34.0 * k;
    let base = h - 30.0 * k;
    let mid = base - 18.0 * k;
    let shadow = rgba(0, 0, 0, 0.65);

    c.save();
    c.st.base = Base::Alphabetic;
    let band_h = 96.0 * k;
    c.shadow(shadow, 0.0);
    c.st.fill = Fill::Linear(0.0, 0.0, 560.0 * k, 0.0, vec![(0.0, rgba(0, 0, 0, 0.62)), (1.0, rgba(0, 0, 0, 0.0))]);
    c.fill_rect(0.0, h - band_h, 560.0 * k, band_h);
    c.st.fill = Fill::Linear(w, 0.0, w - 460.0 * k, 0.0, vec![(0.0, rgba(0, 0, 0, 0.62)), (1.0, rgba(0, 0, 0, 0.0))]);
    c.fill_rect(w - 460.0 * k, h - band_h, 460.0 * k, band_h);
    c.shadow(shadow, 6.0 * k);

    // money
    let mut x = pad;
    c.fill_color(hex(0x8fd16a));
    c.font(700.0, 30.0 * k);
    c.fill_text("$", x, mid + 11.0 * k);
    x += c.measure("$") + 3.0 * k;
    c.fill_color(hex(WHITE));
    let money = (n(&s["money"]) as i64).to_string();
    c.fill_text(&money, x, mid + 11.0 * k);
    x += c.measure(&money) + 34.0 * k;

    // health
    let hp_color = hex(if hp <= 20 { LOW } else { WHITE });
    c.fill_color(hp_color);
    cross(c, x + 14.0 * k, mid, 14.0 * k);
    x += 38.0 * k;
    c.font(700.0, 52.0 * k);
    let hp_s = hp.to_string();
    let hp_w = c.measure("100").max(c.measure(&hp_s));
    c.fill_text(&hp_s, x, base);
    c.st.blur = 0.0;
    bar(c, x, base + 8.0 * k, hp_w, 4.0 * k, hp as f32 / 100.0, hp_color);
    c.st.blur = 6.0 * k;
    x += hp_w + 30.0 * k;

    // armor
    let armor = n(&s["armor"]) as i64;
    c.fill_color(if armor > 0 { hex(WHITE) } else { rgba(242, 242, 242, 0.35) });
    shield(c, x + 13.0 * k, mid, 16.0 * k, s["helmet"].as_bool().unwrap_or(false));
    x += 38.0 * k;
    c.font(700.0, 52.0 * k);
    let ar_s = armor.to_string();
    let ar_w = c.measure("100").max(c.measure(&ar_s));
    c.fill_text(&ar_s, x, base);
    c.st.blur = 0.0;
    bar(c, x, base + 8.0 * k, ar_w, 4.0 * k, armor as f32 / 100.0, hex(WHITE));
    c.st.blur = 6.0 * k;

    // ammo
    let right = w - pad;
    if !s["clip"].is_null() {
        c.st.align = Align::Right;
        c.font(600.0, 28.0 * k);
        c.fill_color(rgba(242, 242, 242, 0.7));
        let res = (n(&s["reserve"]) as i64).to_string();
        c.fill_text(&res, right, base);
        let mut rx = right - c.measure(&res) - 10.0 * k;
        c.fill_text("/", rx, base);
        rx -= c.measure("/") + 10.0 * k;
        c.font(700.0, 52.0 * k);
        let clip = n(&s["clip"]) as i64;
        c.fill_color(hex(if clip == 0 { LOW } else { WHITE }));
        let cs = clip.to_string();
        c.fill_text(&cs, rx, base);
        rx -= c.measure(&cs) + 18.0 * k;
        c.fill_color(hex(WHITE));
        bullets(c, rx - 26.0 * k, mid, 26.0 * k);
        c.st.align = Align::Left;
    }

    // inventory
    let mut items: Vec<String> = s["inv"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
    items.sort_by_key(|w| slot_of(w));
    if s["kit"].as_bool().unwrap_or(false) {
        items.push("Defuse Kit".into());
    }
    let weapon = s["weapon"].as_str().unwrap_or_default();
    c.st.align = Align::Right;
    c.font(600.0, 21.0 * k);
    let mut iy = h - band_h - 14.0 * k;
    for it in items.iter().rev() {
        let on = it == weapon;
        c.fill_color(if on { hex(WHITE) } else { rgba(242, 242, 242, 0.42) });
        let up = it.to_uppercase();
        c.fill_text(&up, right, iy);
        if on {
            c.st.blur = 0.0;
            let mw = c.measure(&up);
            c.fill_rect(right - mw - 14.0 * k, iy - 15.0 * k, 4.0 * k, 15.0 * k);
            c.st.blur = 6.0 * k;
        }
        iy -= 30.0 * k;
    }
    c.restore();
}

// ---------- keys and speed ----------

const K_W: i64 = 1;
const K_A: i64 = 2;
const K_S: i64 = 4;
const K_D: i64 = 8;
const K_FIRE: i64 = 16;
const K_AIM: i64 = 32;
const K_JUMP: i64 = 64;
const K_DUCK: i64 = 128;
const K_WALK: i64 = 256;
const INK: u32 = 0x0b0d12;
const SPEED_MAX: f64 = 250.0;
const ACCURATE: f64 = 0.34;
const GREEN: u32 = 0x8fd16a;
const GRAPH_H: f32 = 52.0;

fn glass(y: f32, h: f32) -> Fill {
    Fill::Linear(0.0, y, 0.0, y + h, vec![(0.0, rgba(22, 25, 32, 0.62)), (1.0, rgba(8, 10, 14, 0.62))])
}

#[allow(clippy::too_many_arguments)]
fn key(c: &mut Ctx, x: f32, y: f32, w: f32, h: f32, label: &str, on: bool, k: f32, size: f32) {
    c.save();
    let p = round_rect(x, y, w, h, 7.0 * k);
    if on {
        c.shadow(rgba(255, 255, 255, 0.55), 16.0 * k);
        c.fill_color(rgba(242, 242, 242, 0.95));
        c.fill_path(&p);
        c.st.blur = 0.0;
    } else {
        c.st.fill = glass(y, h);
        c.fill_path(&p);
        c.st.line_width = 1.5 * k;
        c.stroke_color(rgba(242, 242, 242, 0.2));
        c.stroke_path(&p);
        c.fill_color(rgba(242, 242, 242, 0.1));
        c.fill_rect(x + 7.0 * k, y + h - 3.0 * k, w - 14.0 * k, 1.5 * k);
    }
    if !label.is_empty() {
        c.fill_color(if on { hex(INK) } else { rgba(242, 242, 242, 0.62) });
        c.font(700.0, size * k);
        c.st.align = Align::Center;
        c.st.base = Base::Middle;
        c.fill_text(label, x + w / 2.0, y + h / 2.0 + 1.5 * k);
    }
    c.restore();
}

#[allow(clippy::too_many_arguments)]
fn mouse(c: &mut Ctx, x: f32, y: f32, w: f32, h: f32, fire: bool, aim: bool, k: f32) {
    let r = w / 2.0;
    let split = y + h * 0.44;
    c.save();
    let body = round_rect(x, y, w, h, r);
    c.st.fill = glass(y, h);
    c.fill_path(&body);
    c.st.line_width = 1.5 * k;
    c.stroke_color(rgba(242, 242, 242, 0.2));
    c.stroke_path(&body);
    for (left, on) in [(true, fire), (false, aim)] {
        c.save();
        c.clip_path(&body);
        let gap = 2.0 * k;
        let rect = if left { Rect::from_xywh(x, y, w / 2.0 - gap, split - y - gap) } else { Rect::from_xywh(x + w / 2.0 + gap, y, w / 2.0 - gap, split - y - gap) };
        if on {
            c.shadow(rgba(255, 255, 255, 0.55), 16.0 * k);
            c.fill_color(rgba(242, 242, 242, 0.95));
        } else {
            c.fill_color(rgba(242, 242, 242, 0.06));
        }
        if let Some(rc) = rect {
            c.fill_path(&PathBuilder::from_rect(rc));
        }
        c.restore();
    }
    c.fill_color(rgba(242, 242, 242, 0.45));
    let wheel = round_rect(x + w / 2.0 - 2.5 * k, y + h * 0.13, 5.0 * k, h * 0.18, 2.5 * k);
    c.fill_path(&wheel);
    c.restore();
}

fn draw_keys(c: &mut Ctx, s: &Value) {
    let (w, h) = (c.w(), c.h());
    let _ = w;
    let k = c.w().min(h) / 1080.0;
    let m = n(&s["keys"]) as i64;
    let on = |b: i64| m & b != 0;
    let (u, gap) = (46.0 * k, 6.0 * k);
    let block = u * 3.0 + gap * 2.0;
    let (mw, mh) = (58.0 * k, 88.0 * k);
    let total = block + 18.0 * k + mw;
    let row_h = [u, u, 30.0 * k, 22.0 * k];
    let height = row_h.iter().sum::<f32>() + gap * 3.0 + (GRAPH_H + 8.0) * k;
    let x0 = 40.0 * k;
    let y0 = h / 2.0 - height / 2.0;

    c.save();
    // backdrop: gradient from the left edge, fading out at top and bottom
    let (bw, by0, bh) = (x0 + total + 140.0 * k, y0 - 60.0 * k, height + 120.0 * k);
    c.save();
    if let Some(r) = Rect::from_xywh(0.0, by0, bw, bh) {
        c.clip_path(&PathBuilder::from_rect(r));
    }
    c.st.fill = Fill::Linear(0.0, 0.0, bw, 0.0, vec![(0.0, rgba(0, 0, 0, 0.55)), (0.55, rgba(0, 0, 0, 0.3)), (1.0, rgba(0, 0, 0, 0.0))]);
    c.fill_rect(0.0, by0, bw, bh);
    c.st.erase = true;
    c.st.fill = Fill::Linear(0.0, by0, 0.0, by0 + bh, vec![(0.0, rgba(0, 0, 0, 1.0)), (0.28, rgba(0, 0, 0, 0.0)), (0.72, rgba(0, 0, 0, 0.0)), (1.0, rgba(0, 0, 0, 1.0))]);
    c.fill_rect(0.0, by0, bw, bh);
    c.restore();

    let mut y = y0;
    key(c, x0 + u + gap, y, u, u, "W", on(K_W), k, 20.0);
    y += u + gap;
    key(c, x0, y, u, u, "A", on(K_A), k, 20.0);
    key(c, x0 + u + gap, y, u, u, "S", on(K_S), k, 20.0);
    key(c, x0 + (u + gap) * 2.0, y, u, u, "D", on(K_D), k, 20.0);
    y += u + gap;
    let half = (block - gap) / 2.0;
    key(c, x0, y, half, row_h[2], "SHIFT", on(K_WALK), k, 13.0);
    key(c, x0 + half + gap, y, half, row_h[2], "CTRL", on(K_DUCK), k, 13.0);
    y += row_h[2] + gap;
    key(c, x0, y, block, row_h[3], "", on(K_JUMP), k, 20.0);
    y += row_h[3] + gap;

    let mx = x0 + block + 18.0 * k;
    let my = y0 + (y - y0 - gap) / 2.0 - mh / 2.0;
    mouse(c, mx, my, mw, mh, on(K_FIRE), on(K_AIM), k);

    speed_monitor(c, s, x0, y + 4.0 * k, total, GRAPH_H * k, k);
    c.restore();
}

#[allow(clippy::too_many_arguments)]
fn speed_monitor(c: &mut Ctx, s: &Value, x: f32, y: f32, w: f32, h: f32, k: f32) {
    let mut trail: Vec<f64> = s["trail"].as_array().map(|a| a.iter().map(n).collect()).unwrap_or_default();
    if trail.is_empty() {
        trail.push(n(&s["speed"]));
    }
    let num_w = 54.0 * k;
    let gw = w - num_w - 8.0 * k;
    let pad = 6.0 * k;
    let (top, bot) = (y + pad, y + h - pad);
    let y_of = |v: f64| bot - (bot - top) * (v.max(0.0) / SPEED_MAX).min(1.0) as f32;
    let len = trail.len();
    let x_of = |i: usize| x + pad + (gw - pad * 2.0) * if len < 2 { 1.0 } else { i as f32 / (len - 1) as f32 };
    let ok = |v: f64| v <= SPEED_MAX * ACCURATE;

    c.save();
    let screen = round_rect(x, y, gw, h, 7.0 * k);
    c.st.fill = glass(y, h);
    c.fill_path(&screen);
    c.st.line_width = 1.5 * k;
    c.stroke_color(rgba(242, 242, 242, 0.2));
    c.stroke_path(&screen);
    c.clip_path(&screen);
    c.stroke_color(rgba(242, 242, 242, 0.05));
    c.st.line_width = k;
    let mut gx = x + 12.0 * k;
    while gx < x + gw {
        if let Some(p) = line(gx, y, gx, y + h) {
            c.stroke_path(&p);
        }
        gx += 12.0 * k;
    }
    let ty = y_of(SPEED_MAX * ACCURATE);
    c.st.dash = Some(vec![4.0 * k, 4.0 * k]);
    c.stroke_color(rgba(143, 209, 106, 0.35));
    if let Some(p) = line(x, ty, x + gw, ty) {
        c.stroke_path(&p);
    }
    c.st.dash = None;

    c.st.round = true;
    c.st.line_width = 2.4 * k;
    for i in 1..len {
        let col = hex(if ok(trail[i]) { GREEN } else { WHITE });
        c.st.alpha = 0.15 + 0.85 * (i as f32 / (len - 1) as f32);
        c.stroke_color(col);
        c.shadow(col, 8.0 * k);
        if let Some(p) = line(x_of(i - 1), y_of(trail[i - 1]), x_of(i), y_of(trail[i])) {
            c.stroke_path(&p);
        }
    }
    c.st.alpha = 1.0;
    for sh in s["shots"].as_array().into_iter().flatten() {
        let i = n(sh) as usize;
        if i >= len {
            continue;
        }
        let col = hex(if ok(trail[i]) { GREEN } else { 0xff4040 });
        c.fill_color(col);
        c.shadow(col, 10.0 * k);
        if let Some(p) = circle(x_of(i), y_of(trail[i]), 3.6 * k) {
            c.fill_path(&p);
        }
    }
    let last = len - 1;
    let hc = hex(if ok(trail[last]) { GREEN } else { WHITE });
    c.fill_color(hc);
    c.shadow(hc, 14.0 * k);
    if let Some(p) = circle(x_of(last), y_of(trail[last]), 4.0 * k) {
        c.fill_path(&p);
    }
    c.restore();

    let sp = if s["speed"].is_null() { trail[last] } else { n(&s["speed"]) };
    let sp = sp.round().max(0.0);
    c.save();
    c.st.align = Align::Right;
    c.st.base = Base::Alphabetic;
    c.fill_color(hex(if ok(sp) { GREEN } else { WHITE }));
    c.shadow(if ok(sp) { rgba(143, 209, 106, 0.5) } else { rgba(0, 0, 0, 0.65) }, 8.0 * k);
    c.font(700.0, 30.0 * k);
    c.fill_text(&(sp as i64).to_string(), x + w, y + h * 0.62);
    c.st.blur = 0.0;
    c.font(600.0, 11.0 * k);
    c.fill_color(rgba(242, 242, 242, 0.5));
    c.fill_text("SPEED", x + w, y + h * 0.62 + 15.0 * k);
    c.restore();
}

// ---------- clip frames ----------

// ---------- whose moment it is ----------

/// Where the player's name goes
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// in the middle of the bottom row of our own HUD, all the time
    Row,
    /// under the score of the game's HUD, a few seconds at the start, like the game's own notices.
    /// The HUD moves with the player's settings
    Top(HudBox),
    /// the frame is clean: at the bottom, a few seconds at the start
    Flash,
}

/// How the game places its HUD: safezoney and hud_scaling
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudBox {
    pub edge: f32,
    pub scale: f32,
}
impl Default for HudBox {
    fn default() -> Self {
        HudBox { edge: 1.0, scale: 1.0 }
    }
}
impl HudBox {
    /// From cs2_machine_convars.vcfg
    pub fn read(vcfg: &str) -> HudBox {
        let mut b = HudBox::default();
        for l in vcfg.lines() {
            let mut p = l.split('"').skip(1).step_by(2);
            let (Some(k), Some(v)) = (p.next(), p.next().and_then(|v| v.parse::<f32>().ok())) else { continue };
            match k.split('$').next() {
                Some("safezoney") => b.edge = v.clamp(0.5, 1.0),
                Some("hud_scaling") => b.scale = v.clamp(0.5, 1.5),
                _ => {}
            }
        }
        b
    }
}

pub struct Nick {
    name: String,
    /// a font that has all the letters, None is the font of the HUD
    font: Option<&'static [u8]>,
    avatar: Option<Pixmap>,
    place: Place,
    /// second it appears at
    from: f64,
}

const FLASH_IN: f64 = 0.25;
const FLASH_HOLD: f64 = 3.0;
const FLASH_OUT: f64 = 0.5;

impl Nick {
    /// avatar: bytes of a picture
    pub fn new(name: &str, avatar: Option<&[u8]>, place: Place, from: f64) -> Nick {
        let avatar = avatar.and_then(|b| image::load_from_memory(b).ok()).and_then(|i| {
            let i = i.to_rgba8();
            let mut p = Pixmap::new(i.width(), i.height())?;
            for (d, s) in p.pixels_mut().iter_mut().zip(i.pixels()) {
                *d = tiny_skia::ColorU8::from_rgba(s[0], s[1], s[2], s[3]).premultiply();
            }
            Some(p)
        });
        Nick { name: name.trim().to_string(), font: font_for(name), avatar, place, from }
    }

    /// 0..1 at a second of the clip
    fn alpha(&self, t: f64) -> f32 {
        let t = t - self.from;
        match self.place {
            Place::Flash | Place::Top(_) => (t / FLASH_IN).min((FLASH_HOLD + FLASH_OUT - t) / FLASH_OUT).clamp(0.0, 1.0) as f32,
            _ => (t >= 0.0) as u8 as f32,
        }
    }

    /// Seconds when it looks different than before
    fn times(&self) -> Vec<f64> {
        if self.place == Place::Row {
            return vec![self.from];
        }
        let ramp = |a: f64, len: f64| (0..=(len * 30.0).round() as usize).map(move |i| a + i as f64 / 30.0);
        ramp(self.from, FLASH_IN).chain([self.from + FLASH_IN]).chain(ramp(self.from + FLASH_HOLD, FLASH_OUT)).chain([self.from + FLASH_HOLD + FLASH_OUT]).collect()
    }
}

/// Names have any letters in them: the first font that has them all, or the one that has the most
fn font_for(name: &str) -> Option<&'static [u8]> {
    static MORE: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
    let lacks = |d: &'static [u8]| face(d, 700.0).map_or(usize::MAX, |f| name.chars().filter(|c| !c.is_whitespace() && f.glyph_index(*c).is_none()).count());
    let own = lacks(font().data);
    if own == 0 {
        return None;
    }
    let more = MORE.get_or_init(|| {
        let files = ["segoeuib.ttf", "msyhbd.ttc", "malgunbd.ttf", "YuGothB.ttc", "leelauib.ttf", "seguisym.ttf"];
        files.iter().filter_map(|f| std::fs::read(Path::new(r"C:\Windows\Fonts").join(f)).ok()).map(|d| &*Box::leak(d.into_boxed_slice())).collect()
    });
    more.iter().copied().map(|d| (lacks(d), d)).min_by_key(|x| x.0).filter(|x| x.0 < own).map(|x| x.1)
}

/// The name in a size that fits the width; one that is still too long is cut
fn fit(c: &mut Ctx, name: &str, weight: f32, size: f32, least: f32, width: f32) -> String {
    c.font(weight, size);
    let w = c.measure(name);
    if w <= width {
        return name.to_string();
    }
    c.font(weight, (size * width / w).max(least));
    let mut s: Vec<char> = name.chars().collect();
    let mut out = name.to_string();
    while c.measure(&out) > width && s.pop().is_some() {
        out = format!("{}...", s.iter().collect::<String>().trim_end());
    }
    out
}

fn draw_nick(c: &mut Ctx, n: &Nick) {
    let (w, h) = (c.w(), c.h());
    let k = w.min(h) / 1080.0;
    c.save();
    c.st.family = n.font;
    c.shadow(rgba(0, 0, 0, 0.75), 6.0 * k);
    let band = 96.0 * k;
    let free = w - 2.0 * 540.0 * k;
    let (room, mid) = match n.place {
        // between the radar and the killfeed, right under the players
        Place::Top(b) => (w - 2.0 * 400.0 * k * b.scale, h * (1.0 - b.edge) / 2.0 + 200.0 * k * b.scale),
        // the row has room between the health and the weapon
        _ if free >= 300.0 * k => (free, h - band / 2.0),
        // a tall frame doesn't, there it goes over the row
        _ => (w * 0.7, h - band * 1.5 - 16.0 * k),
    };
    let (a, gap) = (56.0 * k, 16.0 * k);
    let pic = if n.avatar.is_some() { a + gap } else { 0.0 };
    let t = fit(c, &n.name, 700.0, 42.0 * k, 24.0 * k, room - pic);
    let all = pic + c.measure(&t);
    let x = w / 2.0 - all / 2.0;
    // the same darkening as under the rest of the row, fading to both sides
    let half = all / 2.0 + 150.0 * k;
    c.save();
    c.shadow(Color::TRANSPARENT, 0.0);
    // in one piece: two halves leave a light seam in the middle at some widths of the name
    let dark = |v| rgba(0, 0, 0, v);
    c.st.fill = Fill::Linear(w / 2.0 - half, 0.0, w / 2.0 + half, 0.0, vec![(0.0, dark(0.0)), (0.275, dark(0.45)), (0.5, dark(0.6)), (0.725, dark(0.45)), (1.0, dark(0.0))]);
    c.fill_rect(w / 2.0 - half, mid - band / 2.0, 2.0 * half, band);
    c.restore();
    if let Some(p) = &n.avatar {
        let (sx, sy) = (a / p.width() as f32, a / p.height() as f32);
        let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
        c.pm.draw_pixmap(0, 0, p.as_ref(), &paint, Transform::from_row(sx, 0.0, 0.0, sy, x, mid - a / 2.0), None);
    }
    c.fill_color(hex(WHITE));
    c.st.base = Base::Middle;
    c.fill_text(&t, x + pic, mid);
    c.restore();
}

struct Seg {
    key: String,
    hud: Option<Value>,
    keys: Option<Value>,
    nick: f32,
    t: f64,
}

fn hud_segments(samples: &[Value], clip_start: f64) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    for s in samples {
        let key = serde_json::to_string(&[&s["hp"], &s["armor"], &s["helmet"], &s["kit"], &s["money"], &s["weapon"], &s["clip"], &s["reserve"], &s["inv"], &s["top"]]).unwrap_or_default();
        if out.last().is_some_and(|l| l.key == key) {
            continue;
        }
        out.push(Seg { key, hud: Some(s.clone()), keys: None, nick: 0.0, t: ((n(&s["t"]) - clip_start) / TICKRATE).max(0.0) });
    }
    out
}

const TRAIL_SAMPLES: usize = 48;

fn key_segments(kd: &Value, clip_start: f64) -> Vec<Seg> {
    let Some(keys) = kd["keys"].as_array().filter(|a| !a.is_empty()) else { return vec![] };
    let speed: Vec<f64> = kd["speed"].as_array().map(|a| a.iter().map(n).collect()).unwrap_or_default();
    let (from, step) = (n(&kd["from"]), n(&kd["step"]).max(1.0));
    let shots: Vec<f64> = kd["shots"].as_array().map(|a| a.iter().map(n).collect()).unwrap_or_default();
    let mut out = Vec::new();
    for (i, kv) in keys.iter().enumerate() {
        let tick = from + i as f64 * step;
        if tick < clip_start {
            continue;
        }
        let a = i.saturating_sub(TRAIL_SAMPLES);
        let trail: Vec<f64> = speed.get(a..=(i.min(speed.len().saturating_sub(1)))).map(<[f64]>::to_vec).unwrap_or_default();
        let sh: Vec<i64> = shots.iter().map(|st| ((st - from) / step).round() as i64 - a as i64).filter(|j| *j >= 0 && (*j as usize) < trail.len()).collect();
        let state = serde_json::json!({ "keys": kv, "speed": speed.get(i).copied().unwrap_or(0.0), "trail": trail, "shots": sh });
        let key = serde_json::to_string(&[&state["keys"], &state["trail"], &state["shots"]]).unwrap_or_default();
        out.push(Seg { key, hud: None, keys: Some(state), nick: 0.0, t: (tick - clip_start) / TICKRATE });
    }
    out
}

/// Frames of one clip: PNGs and hud.ffconcat in dir. data is {hud, keys} from scripts/hud.cjs;
/// panels: whether to draw the match HUD; nick: whose moment it is; end: second where the clip itself ends (replays and spawn come after, no HUD)
pub fn render_frames(data: &Value, clip_start: i64, w: u32, h: u32, dir: &Path, end: Option<f64>, panels: bool, nick: Option<&Nick>, stop: &dyn Fn() -> bool) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let cs = clip_start as f64;
    let raw = if panels { hud_segments(data["hud"].as_array().map(Vec::as_slice).unwrap_or(&[]), cs) } else { vec![] };
    let keys = key_segments(&data["keys"], cs);
    let hidden = |t: f64| end.is_some_and(|e| t >= e);
    let mut times: Vec<f64> = std::iter::once(0.0).chain(raw.iter().map(|x| x.t)).chain(keys.iter().map(|x| x.t)).chain(nick.map(Nick::times).unwrap_or_default()).chain(end).filter(|t| *t >= 0.0).collect();
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    times.dedup();
    let mut segs: Vec<Seg> = Vec::new();
    let (mut hi, mut ki): (isize, isize) = (-1, -1);
    for t in times {
        while ((hi + 1) as usize) < raw.len() && raw[(hi + 1) as usize].t <= t {
            hi += 1;
        }
        while ((ki + 1) as usize) < keys.len() && keys[(ki + 1) as usize].t <= t {
            ki += 1;
        }
        let hs = (hi >= 0).then(|| &raw[hi as usize]);
        let ks = (ki >= 0).then(|| &keys[ki as usize]);
        let shown = nick.map_or(0.0, |n| n.alpha(t));
        let seg = if hidden(t) || (hs.is_none() && ks.is_none() && shown <= 0.0) {
            Seg { key: "empty".into(), hud: None, keys: None, nick: 0.0, t }
        } else {
            Seg {
                key: format!("{}|{}|{shown:.2}", hs.map_or("", |x| x.key.as_str()), ks.map_or("", |x| x.key.as_str())),
                hud: hs.and_then(|x| x.hud.clone()),
                keys: ks.and_then(|x| x.keys.clone()),
                nick: shown,
                t,
            }
        };
        if segs.last().is_some_and(|l| l.key == seg.key) {
            continue;
        }
        segs.push(seg);
    }
    let mut ctx = Ctx::new(w, h).ok_or(t!("HUD frame: invalid size"))?;
    // it's the same in all frames, so it's drawn once
    let name_pic = nick.and_then(|n| {
        let mut c = Ctx::new(w, h)?;
        draw_nick(&mut c, n);
        Some(c.pm)
    });
    let mut cache: HashMap<String, String> = HashMap::new();
    let mut list = String::from("ffconcat version 1.0\n");
    for (i, s) in segs.iter().enumerate() {
        if stop() {
            return Err(t!("render stopped").into());
        }
        let name = match cache.get(&s.key) {
            Some(n) => n.clone(),
            None => {
                let name = format!("f{:04}.png", cache.len());
                ctx.clear();
                if let Some(hd) = &s.hud {
                    draw_hud(&mut ctx, hd);
                }
                if let Some(kd) = &s.keys {
                    draw_keys(&mut ctx, kd);
                }
                if let Some(p) = name_pic.as_ref().filter(|_| s.nick > 0.0) {
                    ctx.pm.draw_pixmap(0, 0, p.as_ref(), &PixmapPaint { opacity: s.nick, ..Default::default() }, Transform::identity(), None);
                }
    ctx.pm.save_png(dir.join(&name)).map_err(|e| t!("HUD frame: {e}", e))?;
                cache.insert(s.key.clone(), name.clone());
                name
            }
        };
        list += &format!("file '{name}'\n");
        if let Some(nx) = segs.get(i + 1) {
            list += &format!("duration {:.4}\n", nx.t - s.t);
        }
    }
    if let Some(l) = segs.last() {
        list += &format!("file '{}'\n", cache[&l.key]);
    }
    std::fs::write(dir.join("hud.ffconcat"), list).map_err(|e| e.to_string())
}

/// One frame for checking the look (tests and debugging)
pub fn sample_png(path: &Path, w: u32, h: u32) -> Result<(), String> {
    let mut ctx = Ctx::new(w, h).ok_or("size")?;
    // grey background so the backdrops are visible
    ctx.pm.fill(Color::from_rgba8(110, 105, 95, 255));
    let hud = serde_json::json!({
        "hp": 76, "armor": 100, "helmet": true, "kit": false, "money": 3450, "weapon": "AK-47", "clip": 23, "reserve": 90,
        "inv": ["AK-47", "Glock-18", "Knife", "Flashbang", "Smoke Grenade"],
        "top": { "ct": 7, "t": 9, "side": 2, "time": 74, "bomb": false, "round": 17, "ctAlive": 3, "tAlive": 4 }
    });
    let keys = serde_json::json!({ "keys": 1 | 16 | 256, "speed": 63, "trail": (0..48).map(|i| 230.0 - i as f64 * 3.5).collect::<Vec<_>>(), "shots": [30, 44] });
    draw_hud(&mut ctx, &hud);
    draw_keys(&mut ctx, &keys);
    ctx.pm.save_png(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_settings_of_the_game_are_read() {
        let b = HudBox::read("\t\t\"safezonex\"\t\t\"1\"\n\t\t\"safezoney\"\t\t\"0.85\"\n\t\t\"hud_scaling$3\"\t\t\"0.9\"\n");
        assert_eq!(b, HudBox { edge: 0.85, scale: 0.9 });
        assert_eq!(HudBox::read("nothing"), HudBox::default());
    }

    #[test]
    fn the_name_is_shown_when_it_should_be() {
        let dir = std::env::temp_dir().join(format!("fl_nick_{}", std::process::id()));
        let frames = |place, from| {
            let _ = std::fs::remove_dir_all(&dir);
            render_frames(&Value::Null, 0, 640, 360, &dir, Some(8.0), false, Some(&Nick::new("somebody", None, place, from)), &|| false).unwrap();
            let list = std::fs::read_to_string(dir.join("hud.ffconcat")).unwrap();
            let files: Vec<String> = list.lines().filter_map(|l| l.strip_prefix("file '")).map(|l| l.trim_end_matches('\'').to_string()).collect();
            let times: Vec<f64> = list.lines().filter_map(|l| l.strip_prefix("duration ")).map(|d| d.parse().unwrap()).collect();
            let ink = |f: &String| Pixmap::load_png(dir.join(f)).unwrap().pixels().iter().map(|p| p.alpha() as u32).max().unwrap();
            (files.iter().map(ink).collect::<Vec<_>>(), times)
        };
        // all the time, but not in the replays after the clip
        let (ink, times) = frames(Place::Row, 0.0);
        assert!(ink.len() == 3 && ink[0] > 150 && ink[1] == 0 && times == [8.0], "{ink:?} {times:?}");
        // after the camera has flown in
        let (ink, times) = frames(Place::Row, 2.0);
        assert!(ink[0] == 0 && ink[1] > 150 && times[..2] == [2.0, 6.0], "{ink:?} {times:?}");
        // a few seconds, coming and going softly
        for place in [Place::Flash, Place::Top(HudBox::default())] {
            let (ink, times) = frames(place, 0.0);
            let top = ink.iter().position(|i| *i == *ink.iter().max().unwrap()).unwrap();
            assert!(ink[0] == 0 && ink[..=top].is_sorted() && *ink.last().unwrap() == 0, "{ink:?}");
            assert!((times.iter().sum::<f64>() - 3.5).abs() < 0.01 && times.iter().any(|t| *t > 2.5), "{times:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_and_foreign_names_fit() {
        let mut c = Ctx::new(1440, 1080).unwrap();
        assert_eq!(fit(&mut c, "short", 700.0, 42.0, 24.0, 360.0), "short");
        let t = fit(&mut c, &"W".repeat(60), 700.0, 42.0, 24.0, 360.0);
        assert!(t.ends_with("...") && t.len() > 8 && c.measure(&t) <= 360.0, "{t}");
        assert!(font_for("Harrow").is_none());
        if Path::new(r"C:\Windows\Fonts\msyhbd.ttc").exists() {
            assert!(font_for("玩家").is_some());
        }
    }

    /// The band under the name has no seam, whatever the width of the name is
    #[test]
    fn the_band_is_in_one_piece() {
        for place in [Place::Row, Place::Top(HudBox::default()), Place::Flash] {
            for n in 1..=24 {
                let name = &"Harrow MrBuckets il1 WMW"[..n];
                let mut c = Ctx::new(1920, 1080).unwrap();
                draw_nick(&mut c, &Nick::new(name, None, place, 0.0));
                let alpha = |x: u32, y: u32| c.pm.pixel(x, y).unwrap().alpha() as i32;
                // a few pixels under the top edge of the band, over the letters
                let y = (0..1080).find(|&y| alpha(900, y) > 100).unwrap() + 4;
                for x in 1..1920 {
                    let step = (alpha(x, y) - alpha(x - 1, y)).abs();
                    assert!(step <= 3, "{name:?}: a step of {step} at {x}");
                }
            }
        }
    }

    /// CLIPFORGE_NICK=<folder>: the name in every place, to look at
    #[test]
    fn name_pictures() {
        let Some(out) = std::env::var_os("CLIPFORGE_NICK") else { return };
        let av = std::fs::read(Path::new(&out).join("avatar.png")).ok();
        for (f, name, place, w, h) in [
            ("row", "MrBuckets", Place::Row, 1920, 1080), ("row43", "MrBuckets", Place::Row, 1440, 1080), ("tall", "MrBuckets", Place::Row, 1080, 1920),
            ("top", "Harrow", Place::Top(HudBox::default()), 1920, 1080), ("long", "a very long name 玩家 of somebody", Place::Top(HudBox::default()), 1440, 1080),
        ] {
            let mut c = Ctx::new(w, h).unwrap();
            draw_nick(&mut c, &Nick::new(name, av.as_deref(), place, 0.0));
            c.pm.save_png(Path::new(&out).join(format!("o_{f}.png"))).unwrap();
        }
    }

    // real demo: CF_HUD_DEMO=<.dem> CF_HUD_OUT=<folder>
    #[test]
    fn demo_frames() {
        let (Some(demo), Some(out)) = (std::env::var_os("CF_HUD_DEMO"), std::env::var_os("CF_HUD_OUT")) else { return };
        let demo = demo.to_string_lossy().into_owned();
        let p = crate::demo::parse(&demo, 1.5, 2.0).unwrap();
        let c = p.clips.iter().max_by_key(|c| c.kills).unwrap();
        let ranges = serde_json::to_string(&[[c.start, c.end]]).unwrap();
        let raw = crate::rec::render::parse_hud(demo.clone(), c.steamid.clone(), ranges, Some("hud,keys".into())).unwrap();
        let v: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap();
        let t = std::time::Instant::now();
        super::render_frames(&v[0], c.start, 1280, 960, std::path::Path::new(&out), Some((c.end - c.start) as f64 / 64.0), true, None, &|| false).unwrap();
        eprintln!("frames: {:?}", t.elapsed());
    }

    #[test]
    fn sample_frame() {
        let Some(out) = std::env::var_os("CF_HUD_PNG") else { return };
        super::sample_png(std::path::Path::new(&out), 1920, 1080).unwrap();
    }
}
