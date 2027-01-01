// Smooth wheel scrolling for a scrollable: a wheel step doesn't jump, it moves a target, and the page
// catches up with it on an ease-out curve. Quick steps add up into a short glide; nothing overshoots.
// Touchpads (pixel deltas) already scroll smoothly and pass through as they are.
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::operation::Scrollable;
use iced::advanced::widget::{Id, Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay};
use iced::widget::scrollable::AbsoluteOffset;
use iced::{Element, Event, Length, Rectangle, Size, Vector, window};
use std::time::Instant;

/// how much further a wheel step goes than the scrollable's own 60 px
const STEP: f32 = 1.6;
/// catch-up speed, 1/s: about 0.2 s to settle
const RATE: f32 = 16.0;

pub struct Glide<'a, M, T, R> {
    content: Element<'a, M, T, R>,
    id: Id,
    on_move: Option<M>,
    on_wheel: Option<M>,
}

pub fn glide<'a, M, T, R>(content: impl Into<Element<'a, M, T, R>>, id: impl Into<Id>) -> Glide<'a, M, T, R> {
    Glide { content: content.into(), id: id.into(), on_move: None, on_wheel: None }
}

impl<'a, M, T, R> Glide<'a, M, T, R> {
    /// Message published on every glide step (the scrollable's own on_scroll doesn't see them)
    pub fn on_move(mut self, m: Option<M>) -> Self {
        self.on_move = m;
        self
    }
    /// Message published when the user turns the wheel or scrolls on a touchpad over the page
    pub fn on_wheel(mut self, m: Option<M>) -> Self {
        self.on_wheel = m;
        self
    }
}

#[derive(Default)]
struct State {
    y: f32,
    target: f32,
    /// the offset this widget set last; anything else means the page moved another way
    set: f32,
    at: Option<Instant>,
}

/// Reads the scrollable's offset and, if asked, scrolls it
struct Probe<'i> {
    id: &'i Id,
    to: Option<f32>,
    got: Option<(f32, f32)>,
}

impl Operation for Probe<'_> {
    fn traverse(&mut self, _: &mut dyn FnMut(&mut dyn Operation)) {}
    fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, content: Rectangle, translation: Vector, state: &mut dyn Scrollable) {
        if id != Some(self.id) {
            return;
        }
        let max = (content.height - bounds.height).max(0.0);
        if let Some(y) = self.to {
            state.scroll_to(AbsoluteOffset { x: None, y: Some(y.clamp(0.0, max)) });
        }
        self.got = Some((translation.y, max));
    }
}

impl<'a, M: Clone, T, R: renderer::Renderer> Glide<'a, M, T, R> {
    fn probe(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &R, to: Option<f32>) -> Option<(f32, f32)> {
        let mut p = Probe { id: &self.id, to, got: None };
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, &mut p as &mut dyn Operation);
        p.got
    }
}

impl<'a, M: Clone, T, R: renderer::Renderer> Widget<M, T, R> for Glide<'a, M, T, R> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn draw(&self, tree: &Tree, renderer: &mut R, theme: &T, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &R, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &R, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle) {
        if let (Some(m), Event::Mouse(mouse::Event::WheelScrolled { .. })) = (&self.on_wheel, event)
            && cursor.is_over(layout.bounds())
        {
            shell.publish(m.clone());
        }
        let wheel = matches!(event, Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Lines { .. } })) && cursor.is_over(layout.bounds());
        if wheel {
            let Some((before, _)) = self.probe(tree, layout, renderer, None) else {
                self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
                return;
            };
            self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
            let Some((after, max)) = self.probe(tree, layout, renderer, None) else { return };
            let moved = after - before;
            if moved.abs() < 0.01 {
                // an inner list took the wheel, or the page is at its end
                return;
            }
            // undo the jump and glide there instead
            self.probe(tree, layout, renderer, Some(before));
            let st = tree.state.downcast_mut::<State>();
            if st.at.is_none() || (st.set - before).abs() > 1.0 {
                st.y = before;
                st.target = before;
            }
            st.target = (st.target + moved * STEP).clamp(0.0, max);
            st.set = before;
            st.at = Some(Instant::now());
            shell.request_redraw();
            return;
        }
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let at = tree.state.downcast_ref::<State>().at;
            if let Some(at) = at {
                let cur = self.probe(tree, layout, renderer, None);
                let st = tree.state.downcast_mut::<State>();
                match cur {
                    // the page moved some other way (scrollbar, keys, a tab switch): stop gliding
                    Some((y, _)) if (y - st.set).abs() > 1.0 => st.at = None,
                    None => st.at = None,
                    Some(_) => {
                        let dt = now.saturating_duration_since(at).as_secs_f32().min(0.05);
                        st.y += (st.target - st.y) * (1.0 - (-RATE * dt).exp());
                        if (st.target - st.y).abs() < 0.5 {
                            st.y = st.target;
                        }
                        let (y, done) = (st.y, st.y == st.target);
                        st.set = y;
                        st.at = if done { None } else { Some(*now) };
                        self.probe(tree, layout, renderer, Some(y));
                        if let Some(m) = &self.on_move {
                            shell.publish(m.clone());
                        }
                        if !done {
                            shell.request_redraw();
                        }
                    }
                }
            }
        }
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &R) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &R, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, M, T, R>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

impl<'a, M: Clone + 'a, T: 'a, R: renderer::Renderer + 'a> From<Glide<'a, M, T, R>> for Element<'a, M, T, R> {
    fn from(g: Glide<'a, M, T, R>) -> Self {
        Element::new(g)
    }
}
