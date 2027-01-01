// A bar that stays at the top edge while the page under it scrolls, like position: sticky. Lives inside the
// scrollable: it goes up with the page until it is TOP from the edge of the window and holds there.
use crate::{BG, col, fade};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::gradient::Linear;
use iced::{Background, Element, Event, Gradient, Length, Point, Radians, Rectangle, Size, Vector};

/// where the bar stops: right under the buttons of the window
pub const TOP: f32 = 44.0;
/// between the bar and the page
pub const GAP: f32 = 18.0;

pub struct Stick<'a, M, T, R> {
    /// the bar, the page
    parts: [Element<'a, M, T, R>; 2],
}

pub fn stick<'a, M, T, R>(bar: impl Into<Element<'a, M, T, R>>, page: impl Into<Element<'a, M, T, R>>) -> Stick<'a, M, T, R> {
    Stick { parts: [bar.into(), page.into()] }
}

/// How far the bar is moved down from its place in the page
fn offset(bounds: Rectangle, viewport: &Rectangle) -> Vector {
    Vector::new(0.0, (viewport.y + TOP - bounds.y).max(0.0))
}

/// The bar where it is now, and while it holds at the top also the strip above it: the page there is dark and
/// doesn't feel the mouse
fn cover(bar: Rectangle, off: Vector, viewport: &Rectangle) -> Rectangle {
    let at = bar + off;
    if off.y > 0.0 { Rectangle { y: viewport.y, height: at.y + at.height - viewport.y, x: viewport.x, width: viewport.width } } else { at }
}

impl<'a, M, T, R: renderer::Renderer> Widget<M, T, R> for Stick<'a, M, T, R> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }
    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.parts);
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        let limits = limits.loose();
        let [bar, page] = &mut self.parts;
        let bar = bar.as_widget_mut().layout(&mut tree.children[0], renderer, &limits);
        let y = bar.size().height + GAP;
        let page = page.as_widget_mut().layout(&mut tree.children[1], renderer, &limits).move_to(Point::new(0.0, y));
        let size = Size::new(limits.max().width, y + page.size().height);
        layout::Node::with_children(size, vec![bar, page])
    }
    fn draw(&self, tree: &Tree, renderer: &mut R, theme: &T, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        let (bar, page) = (layout.child(0), layout.child(1));
        let off = offset(layout.bounds(), viewport);
        let at = bar.bounds() + off;
        let under = if cursor.is_over(cover(bar.bounds(), off, viewport)) { cursor.levitate() } else { cursor };
        self.parts[1].as_widget().draw(&tree.children[1], renderer, theme, style, page, under, viewport);
        // the page goes dark above the bar instead of showing through the gap; comes with the first pixels of the scroll
        let p = ((viewport.y + TOP - layout.bounds().y + 10.0) / 40.0).clamp(0.0, 1.0);
        // its own layer, so it covers the text of the page too
        renderer.with_layer(*viewport, |r| {
            if p > 0.0 {
                let b = Rectangle { height: TOP + at.height + 14.0, ..*viewport };
                let g = Linear::new(Radians(std::f32::consts::PI)).add_stop(0.0, fade(col(BG), p)).add_stop(0.86, fade(col(BG), 0.97 * p)).add_stop(1.0, fade(col(BG), 0.0));
                r.fill_quad(renderer::Quad { bounds: b, ..Default::default() }, Background::Gradient(Gradient::Linear(g)));
            }
            r.with_translation(off, |r| {
                self.parts[0].as_widget().draw(&tree.children[0], r, theme, style, bar, cursor - off, &(*viewport - off));
            });
        });
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &R, operation: &mut dyn Operation) {
        for ((e, t), l) in self.parts.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            e.as_widget_mut().operate(t, l, renderer, operation);
        }
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &R, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle) {
        let (bar, page) = (layout.child(0), layout.child(1));
        let off = offset(layout.bounds(), viewport);
        self.parts[0].as_widget_mut().update(&mut tree.children[0], event, bar, cursor - off, renderer, clipboard, shell, &(*viewport - off));
        let under = if cursor.is_over(cover(bar.bounds(), off, viewport)) { cursor.levitate() } else { cursor };
        self.parts[1].as_widget_mut().update(&mut tree.children[1], event, page, under, renderer, clipboard, shell, viewport);
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &R) -> mouse::Interaction {
        let (bar, page) = (layout.child(0), layout.child(1));
        let off = offset(layout.bounds(), viewport);
        if cursor.is_over(cover(bar.bounds(), off, viewport)) {
            return self.parts[0].as_widget().mouse_interaction(&tree.children[0], bar, cursor - off, &(*viewport - off), renderer);
        }
        self.parts[1].as_widget().mouse_interaction(&tree.children[1], page, cursor, viewport, renderer)
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &R, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, M, T, R>> {
        self.parts[1].as_widget_mut().overlay(&mut tree.children[1], layout.child(1), renderer, viewport, translation)
    }
}

impl<'a, M: 'a, T: 'a, R: renderer::Renderer + 'a> From<Stick<'a, M, T, R>> for Element<'a, M, T, R> {
    fn from(s: Stick<'a, M, T, R>) -> Self {
        Element::new(s)
    }
}
