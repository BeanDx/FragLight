// Tiles that change places by dragging. They go one after another and wrap to the next line. The one under
// the cursor is lifted and follows it, the rest slide apart and show where it lands. Every tile is known by
// its key, so it also slides to its place when tiles are added, removed or put in order from outside.
// A cross on the right of a tile takes it out.
use crate::{ACC, DIM, LINE_HI, RED, ca, col, mix};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self, Text};
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse};
use iced::{Background, Border, Color, Element, Event, Font, Length, Point, Rectangle, Shadow, Size, Vector, window};
use std::collections::HashMap;
use std::time::Instant;

const GAP: f32 = 6.0;
const RADIUS: f32 = 9.0;
/// room on the left of a tile for the dots it is taken by
const GRIP: f32 = 21.0;
/// room on the right of a tile for its cross
const CROSS: f32 = 24.0;
/// catch-up speed of the sliding tiles, 1/s
const RATE: f32 = 18.0;
/// a press becomes a drag after this many pixels
const START: f32 = 4.0;

pub struct Reorder<'a, M, T, R> {
    tiles: Vec<(String, Element<'a, M, T, R>)>,
    on_move: Box<dyn Fn(usize, usize) -> M + 'a>,
    on_remove: Box<dyn Fn(usize) -> M + 'a>,
}

/// Tiles with their keys; the messages get the old and the new place of the dragged one, and the place of the one
/// taken out
pub fn reorder<'a, M, T, R>(tiles: Vec<(String, Element<'a, M, T, R>)>, on_move: impl Fn(usize, usize) -> M + 'a, on_remove: impl Fn(usize) -> M + 'a) -> Reorder<'a, M, T, R> {
    Reorder { tiles, on_move: Box::new(on_move), on_remove: Box::new(on_remove) }
}

struct Drag {
    key: String,
    /// from the corner of the tile to the cursor
    hold: Vector,
    press: Point,
    /// where it lands if dropped now; None: not moved far enough yet
    to: Option<usize>,
}

#[derive(Clone, Copy)]
struct Look {
    at: Point,
    hover: f32,
    lift: f32,
    cross: f32,
}

#[derive(Default)]
struct State {
    drag: Option<Drag>,
    looks: HashMap<String, Look>,
    sizes: HashMap<String, Size>,
    hover: Option<String>,
    /// the mouse is on the cross of the tile under it
    cross: bool,
    last: Option<Instant>,
}

/// Corners of tiles that go one after another in lines not wider than `width`, and the size of it all
fn flow(sizes: &[Size], width: f32) -> (Vec<Point>, Size) {
    let (mut x, mut y, mut line, mut wide) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut at = Vec::with_capacity(sizes.len());
    for s in sizes {
        if x > 0.0 && x + s.width > width {
            (x, y, line) = (0.0, y + line + GAP, 0.0);
        }
        at.push(Point::new(x, y));
        wide = wide.max(x + s.width);
        line = line.max(s.height);
        x += s.width + GAP;
    }
    (at, Size::new(wide, y + line))
}

/// The order of the tiles while `from` is held over the place `to`
fn moved(n: usize, from: usize, to: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).filter(|&i| i != from).collect();
    v.insert(to.min(v.len()), from);
    v
}

/// The place whose middle is the nearest to the middle of the held tile
fn nearest(sizes: &[Size], width: f32, from: usize, mid: Point) -> usize {
    let far = |to: usize| {
        let order = moved(sizes.len(), from, to);
        let at = flow(&order.iter().map(|&i| sizes[i]).collect::<Vec<_>>(), width).0[to];
        at.distance(Point::new(mid.x - sizes[from].width / 2.0, mid.y - sizes[from].height / 2.0))
    };
    (0..sizes.len()).min_by(|&a, &b| far(a).total_cmp(&far(b))).unwrap_or(from)
}

impl<M, T, R> Reorder<'_, M, T, R> {
    fn index(&self, key: &str) -> Option<usize> {
        self.tiles.iter().position(|t| t.0 == key)
    }

    /// The held tile and the place it's over
    fn held(&self, st: &State) -> Option<(usize, usize)> {
        let d = st.drag.as_ref()?;
        Some((self.index(&d.key)?, d.to?))
    }

    fn over(&self, st: &State, p: Point) -> Option<usize> {
        // looks are where the tiles are drawn; their sizes come from the last layout
        self.tiles.iter().position(|(k, _)| st.looks.get(k).is_some_and(|l| st.size(k).is_some_and(|s| Rectangle::new(l.at, s).contains(p))))
    }

    /// The tile whose cross is under the mouse
    fn crossed(&self, st: &State, p: Point) -> Option<usize> {
        self.over(st, p).filter(|&i| {
            let k = &self.tiles[i].0;
            st.looks.get(k).zip(st.size(k)).is_some_and(|(l, s)| p.x >= l.at.x + s.width - CROSS)
        })
    }
}

impl State {
    fn size(&self, key: &str) -> Option<Size> {
        self.sizes.get(key).copied()
    }
}

impl<M, T, R: text::Renderer<Font = Font>> Widget<M, T, R> for Reorder<'_, M, T, R> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }
    fn children(&self) -> Vec<Tree> {
        self.tiles.iter().map(|t| Tree::new(&t.1)).collect()
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children_custom(&self.tiles, |t, e| e.1.as_widget().diff(t), |e| Tree::new(&e.1));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        let width = limits.max().width;
        let grip = if self.tiles.len() > 1 { GRIP } else { 0.0 };
        let inner = layout::Limits::new(Size::ZERO, Size::new((width - grip - CROSS).max(0.0), f32::INFINITY));
        let nodes: Vec<layout::Node> = self.tiles.iter_mut().zip(&mut tree.children)
            .map(|(t, tr)| {
                let n = t.1.as_widget_mut().layout(tr, renderer, &inner);
                let s = n.size();
                layout::Node::with_children(Size::new(s.width + grip + CROSS, s.height), vec![n.move_to(Point::new(grip, 0.0))])
            })
            .collect();
        let sizes: Vec<Size> = nodes.iter().map(|n| n.size()).collect();
        let st = tree.state.downcast_mut::<State>();
        let order = match self.held(st) {
            Some((from, to)) => moved(nodes.len(), from, to),
            None => (0..nodes.len()).collect(),
        };
        let (at, all) = flow(&order.iter().map(|&i| sizes[i]).collect::<Vec<_>>(), width);
        let mut place = vec![Point::ORIGIN; nodes.len()];
        for (&i, p) in order.iter().zip(at) {
            place[i] = p;
        }
        st.sizes = self.tiles.iter().zip(&sizes).map(|(t, s)| (t.0.clone(), *s)).collect();
        // a new tile is at its place at once, there's nowhere for it to slide from
        for (t, p) in self.tiles.iter().zip(&place) {
            st.looks.entry(t.0.clone()).or_insert(Look { at: *p, hover: 0.0, lift: 0.0, cross: 0.0 });
        }
        st.looks.retain(|k, _| self.tiles.iter().any(|t| &t.0 == k));
        layout::Node::with_children(Size::new(width, all.height), nodes.into_iter().zip(place).map(|(n, p)| n.move_to(p)).collect())
    }

    fn draw(&self, tree: &Tree, renderer: &mut R, theme: &T, style: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor, viewport: &Rectangle) {
        let st = tree.state.downcast_ref::<State>();
        let origin = layout.position();
        let held = self.held(st).map(|h| h.0);
        let tile = |i: usize, renderer: &mut R| {
            let Some((look, l)) = st.looks.get(&self.tiles[i].0).zip(layout.children().nth(i)) else { return };
            let off = Vector::new(origin.x + look.at.x - l.position().x, origin.y + look.at.y - l.position().y - 2.0 * look.lift);
            let (h, up) = (look.hover.max(look.lift), look.lift);
            renderer.with_translation(off, |r| {
                let b = l.bounds();
                r.fill_quad(
                    Quad {
                        bounds: b,
                        border: Border { color: mix(mix(col(LINE_HI), col(0x55556a), h), col(ACC), up), width: 1.0, radius: RADIUS.into() },
                        shadow: crate::sh(Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.55 * up), offset: Vector::new(0.0, 7.0 * up), blur_radius: 18.0 * up }),
                        ..Default::default()
                    },
                    Background::Color(mix(mix(col(0x1a1a21), col(0x22222b), h), col(0x292638), up)),
                );
                if self.tiles.len() > 1 {
                    let dot = mix(mix(col(0x4a4a58), col(DIM), h), col(ACC), up);
                    for k in 0..6 {
                        let at = Point::new(b.x + 9.0 + 5.0 * (k % 2) as f32, b.center_y() - 6.0 + 5.0 * (k / 2) as f32);
                        r.fill_quad(Quad { bounds: Rectangle::new(at, Size::new(2.0, 2.0)), border: Border { radius: 1.0.into(), ..Default::default() }, ..Default::default() }, Background::Color(dot));
                    }
                }
                let (x, at) = (look.cross, Point::new(b.x + b.width - CROSS / 2.0 - 2.0, b.center_y()));
                if x > 0.0 {
                    let border = Border { color: ca(RED, 0.5 * x), width: 1.0, radius: 6.0.into() };
                    r.fill_quad(Quad { bounds: Rectangle::new(Point::new(at.x - 9.0, at.y - 9.0), Size::new(18.0, 18.0)), border, ..Default::default() }, Background::Color(ca(RED, 0.1 * x)));
                }
                let sign = Text {
                    content: "✕".to_string(),
                    bounds: Size::new(18.0, 18.0),
                    size: 10.5.into(),
                    line_height: Default::default(),
                    font: r.default_font(),
                    align_x: text::Alignment::Center,
                    align_y: iced::alignment::Vertical::Center,
                    shaping: text::Shaping::Advanced,
                    wrapping: text::Wrapping::None,
                };
                r.fill_text(sign, at, mix(mix(col(0x5c5c6b), col(DIM), h), col(RED), x), *viewport - off);
                if let Some(c) = l.children().next() {
                    self.tiles[i].1.as_widget().draw(&tree.children[i], r, theme, style, c, mouse::Cursor::Unavailable, &(*viewport - off));
                }
            });
        };
        // the place where the held tile lands
        if let Some(l) = held.and_then(|i| layout.children().nth(i)) {
            let border = Border { color: ca(ACC, 0.35), width: 1.0, radius: RADIUS.into() };
            renderer.fill_quad(Quad { bounds: l.bounds(), border, ..Default::default() }, Background::Color(ca(ACC, 0.06)));
        }
        let raised = |i: &usize| held == Some(*i) || st.looks.get(&self.tiles[*i].0).is_some_and(|l| l.lift > 0.0);
        for i in (0..self.tiles.len()).filter(|i| !raised(i)) {
            tile(i, renderer);
        }
        // the lifted one is over everything, text of the others included
        for i in (0..self.tiles.len()).filter(raised) {
            renderer.with_layer(*viewport, |r| tile(i, r));
        }
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, _: &R, _: &mut dyn Clipboard, shell: &mut Shell<'_, M>, _: &Rectangle) {
        let st = tree.state.downcast_mut::<State>();
        // a lone tile has nowhere to go
        if self.tiles.len() < 2 {
            st.drag = None;
        }
        let origin = layout.position();
        let local = |p: Point| Point::new(p.x - origin.x, p.y - origin.y);
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(p) = cursor.position().map(local) else { return };
                let Some(i) = self.over(st, p) else { return };
                if self.crossed(st, p).is_some() {
                    shell.publish((self.on_remove)(i));
                    shell.capture_event();
                    return;
                }
                if self.tiles.len() < 2 {
                    return;
                }
                let key = self.tiles[i].0.clone();
                let at = st.looks[&key].at;
                st.drag = Some(Drag { key, hold: p - at, press: p, to: None });
                shell.capture_event();
                shell.request_redraw();
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let p = cursor.land().position().map(local);
                let from = st.drag.as_ref().and_then(|d| self.index(&d.key));
                if let (Some(p), Some(from)) = (p, from) {
                    let sizes: Vec<Size> = self.tiles.iter().map(|t| st.size(&t.0).unwrap_or(Size::ZERO)).collect();
                    let Some(d) = &mut st.drag else { return };
                    if d.to.is_some() || p.distance(d.press) > START {
                        let at = p - d.hold;
                        let mid = Point::new(at.x + sizes[from].width / 2.0, at.y + sizes[from].height / 2.0);
                        let to = Some(nearest(&sizes, layout.bounds().width, from, mid));
                        if d.to != to {
                            d.to = to;
                            shell.invalidate_layout();
                        }
                        if let Some(l) = st.looks.get_mut(&d.key) {
                            l.at = at;
                        }
                        shell.capture_event();
                    }
                    shell.request_redraw();
                    return;
                }
                let p = cursor.position().map(local);
                let hover = p.and_then(|p| self.over(st, p)).map(|i| self.tiles[i].0.clone());
                let cross = p.is_some_and(|p| self.crossed(st, p).is_some());
                if (&hover, cross) != (&st.hover, st.cross) {
                    (st.hover, st.cross) = (hover, cross);
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let held = self.held(st);
                if st.drag.take().is_some() {
                    if let Some((from, to)) = held.filter(|h| h.0 != h.1) {
                        shell.publish((self.on_move)(from, to));
                    }
                    shell.request_redraw();
                }
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                let dt = st.last.map_or(1.0 / 60.0, |t| now.saturating_duration_since(t).as_secs_f32().min(0.05));
                let k = 1.0 - (-RATE * dt).exp();
                let held = self.held(st).map(|h| h.0);
                let mut going = false;
                let mut step = |v: &mut f32, to: f32, near: f32| {
                    *v += (to - *v) * k;
                    if (to - *v).abs() < near { *v = to } else { going = true }
                };
                for (i, (t, l)) in self.tiles.iter().zip(layout.children()).enumerate() {
                    let hover = st.hover.as_ref() == Some(&t.0) && held.is_none_or(|h| h == i);
                    let Some(look) = st.looks.get_mut(&t.0) else { continue };
                    if held != Some(i) {
                        let to = local(l.position());
                        step(&mut look.at.x, to.x, 0.3);
                        step(&mut look.at.y, to.y, 0.3);
                    }
                    step(&mut look.hover, hover as u8 as f32, 0.02);
                    step(&mut look.cross, (hover && st.cross && held.is_none()) as u8 as f32, 0.02);
                    step(&mut look.lift, (held == Some(i)) as u8 as f32, 0.02);
                }
                st.last = going.then_some(*now);
                if going {
                    shell.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, _: &Rectangle, _: &R) -> mouse::Interaction {
        let st = tree.state.downcast_ref::<State>();
        let o = layout.position();
        if st.drag.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.position().is_some_and(|p| self.crossed(st, Point::new(p.x - o.x, p.y - o.y)).is_some()) {
            mouse::Interaction::Pointer
        } else if self.tiles.len() < 2 {
            mouse::Interaction::None
        } else if cursor.position().is_some_and(|p| self.over(st, Point::new(p.x - o.x, p.y - o.y)).is_some()) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::None
        }
    }
}

impl<'a, M: 'a, T: 'a, R: text::Renderer<Font = Font> + 'a> From<Reorder<'a, M, T, R>> for Element<'a, M, T, R> {
    fn from(r: Reorder<'a, M, T, R>) -> Self {
        Element::new(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_wrap_and_make_room() {
        let s = |w: f32| Size::new(w, 40.0);
        let sizes = [s(60.0), s(100.0), s(60.0), s(60.0)];
        let (at, all) = flow(&sizes, 240.0);
        assert_eq!(at, [Point::new(0.0, 0.0), Point::new(66.0, 0.0), Point::new(172.0, 0.0), Point::new(0.0, 46.0)]);
        assert_eq!(all, Size::new(232.0, 86.0));
        assert_eq!(moved(4, 0, 2), [1, 2, 0, 3]);
        assert_eq!(moved(4, 3, 0), [3, 0, 1, 2]);

        // the held tile is at its own place: nothing moves
        let mid = |i: usize| Point::new(at[i].x + sizes[i].width / 2.0, at[i].y + 20.0);
        for i in 0..4 {
            assert_eq!(nearest(&sizes, 240.0, i, mid(i)), i);
        }
        // past half of the way to the next place it takes that one, before it doesn't
        assert_eq!(nearest(&sizes, 240.0, 0, Point::new(30.0 + 50.0, 20.0)), 0);
        assert_eq!(nearest(&sizes, 240.0, 0, Point::new(30.0 + 56.0, 20.0)), 1);
        // to another line and far outside
        assert_eq!(nearest(&sizes, 240.0, 0, Point::new(30.0, 70.0)), 3);
        assert_eq!(nearest(&sizes, 240.0, 3, Point::new(-500.0, -500.0)), 0);
    }
}
