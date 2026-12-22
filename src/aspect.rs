// Takes the full width it's given and a height in proportion to it, so a video frame keeps its shape
// at any window size
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::{Element, Event, Length, Rectangle, Size, Vector};

pub struct Aspect<'a, M, T, R> {
    content: Element<'a, M, T, R>,
    /// width / height
    ratio: f32,
}

pub fn aspect<'a, M, T, R>(content: impl Into<Element<'a, M, T, R>>, ratio: f32) -> Aspect<'a, M, T, R> {
    Aspect { content: content.into(), ratio }
}

impl<'a, M, T, R: renderer::Renderer> Widget<M, T, R> for Aspect<'a, M, T, R> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        let w = limits.max().width;
        let size = Size::new(w, (w / self.ratio).round());
        let child = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(size, size));
        layout::Node::with_children(size, vec![child])
    }
    fn draw(&self, tree: &Tree, renderer: &mut R, theme: &T, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout.children().next().unwrap(), cursor, viewport);
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &R, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout.children().next().unwrap(), renderer, operation);
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &R, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout.children().next().unwrap(), cursor, renderer, clipboard, shell, viewport);
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &R) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout.children().next().unwrap(), cursor, viewport, renderer)
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &R, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, M, T, R>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, viewport, translation)
    }
}

impl<'a, M: 'a, T: 'a, R: renderer::Renderer + 'a> From<Aspect<'a, M, T, R>> for Element<'a, M, T, R> {
    fn from(a: Aspect<'a, M, T, R>) -> Self {
        Element::new(a)
    }
}
