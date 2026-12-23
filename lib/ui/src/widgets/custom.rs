//! Widget for a drawing of the application's own.

use crate::context::Pointer;
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::KeyEvent;
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::string::String;

#[allow(clippy::type_complexity)]
pub struct Custom<M> {
    paint: Box<dyn Fn(&mut PaintCx<'_>)>,
    label: String,
    size: (i32, i32),
    on_pointer: Option<Box<dyn Fn(Pointer, Size) -> Option<M>>>,
    on_key: Option<Box<dyn Fn(&KeyEvent) -> Option<M>>>,
    on_paste: Option<Box<dyn Fn(&str) -> M>>,
    clips: bool,
}

/// Draws with `paint`. The drawing is recorded with every frame and compared,
/// so it needs no notice about changes. Fills the offered space unless
/// `.natural_size(…)` or `.width(…)` and `.height(…)` say otherwise.
///
/// ```ignore
/// custom(move |cx| {
///     let color = cx.color(Tone::Accent);
///     cx.fill(cx.area(), color);
/// })
/// ```
pub fn custom<M>(paint: impl Fn(&mut PaintCx<'_>) + 'static) -> Custom<M> {
    Custom {
        paint: Box::new(paint),
        label: String::new(),
        size: (0, 0),
        on_pointer: None,
        on_key: None,
        on_paste: None,
        clips: true,
    }
}

impl<M> Custom<M> {
    /// What the drawing shows, for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Logical size instead of all the space.
    pub fn natural_size(mut self, width: i32, height: i32) -> Self {
        self.size = (width, height);
        self
    }

    /// Reaction to the pointer: position in device pixels and size of the
    /// widget. The event counts as handled when there is a message.
    pub fn on_pointer(mut self, message: impl Fn(Pointer, Size) -> Option<M> + 'static) -> Self {
        self.on_pointer = Some(Box::new(message));
        self
    }

    /// Makes it reachable by keyboard and reacts to keys, for example for a
    /// console.
    pub fn on_key(mut self, message: impl Fn(&KeyEvent) -> Option<M> + 'static) -> Self {
        self.on_key = Some(Box::new(message));
        self
    }

    /// Ctrl+V, if `on_key` leaves it.
    pub fn on_paste(mut self, message: impl Fn(&str) -> M + 'static) -> Self {
        self.on_paste = Some(Box::new(message));
        self
    }

    /// Lets the drawing leave its area.
    pub fn unclipped(mut self) -> Self {
        self.clips = false;
        self
    }
}

super::leaf!(Custom<M>);

impl<M: Clone + 'static> Widget<M> for Custom<M> {
    type State = ();

    fn update(&self, old: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        self.size != old.size
    }

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let axis = |natural: i32, full: i32| if natural > 0 { natural } else { full };
        let (w, h) = (cx.px(self.size.0), cx.px(self.size.1));
        limits.fit(
            axis(w, limits.full_width(0)),
            axis(h, limits.full_height(0)),
        )
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        if self.clips {
            cx.clipped(cx.area(), |cx| (self.paint)(cx));
        } else {
            (self.paint)(cx);
        }
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        let message = match event {
            Event::Pointer(p) => {
                let size = cx.size();
                self.on_pointer.as_ref().and_then(|f| f(*p, size))
            }
            Event::Key(key) => {
                let message = self.on_key.as_ref().and_then(|f| f(key));
                let paste = crate::Shortcut::ctrl('v').matches(key)
                    || crate::Shortcut::ctrl('v').with_shift().matches(key);
                if message.is_none() && paste && self.on_paste.is_some() {
                    cx.paste();
                    cx.handled();
                }
                message
            }
            Event::Paste(text) => self.on_paste.as_ref().map(|f| f(text)),
            _ => None,
        };
        if let Some(message) = message {
            cx.emit(message);
            cx.handled();
        }
    }

    fn takes_pointer(&self) -> bool {
        self.on_pointer.is_some() || self.on_key.is_some()
    }

    fn focus(&self, _: &()) -> Focus {
        if self.on_key.is_some() {
            Focus::Inside
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &()) -> Option<Semantics> {
        (!self.label.is_empty()).then(|| Semantics::new(Role::Other, self.label.as_str()))
    }
}
