//! Dragging objects onto something else in the same window, such as a
//! collection in the sidebar.
//!
//! [`Drag`] is shared by the parts of a view: a [`grip`] is what can be taken,
//! a [`target`] where it can be dropped. A `field` moves its tiles by itself;
//! while it does, targets notice the pointer too, and the application asks
//! [`Drag::target`] when the tiles have moved.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec;
use core::cell::Cell;

use synordel_appkit::ui::{
    Children, Cursor, Cut, Element, ElementExt, Event, EventCx, LayoutCx, Limits, Modifiers,
    PaintCx, PointerAction, PointerButton, Size, Tone, UpdateCx, Widget,
    gfx::{Chamfer, Color},
};

#[derive(Default)]
struct Shared {
    /// Something is being dragged with a grip.
    carrying: Cell<bool>,
    /// A field with tiles that can be dragged is on screen.
    field: Cell<bool>,
    over: Cell<Option<u64>>,
}

#[derive(Clone, Default)]
pub struct Drag(Rc<Shared>);

impl Drag {
    /// What the pointer is on.
    pub fn target(&self) -> Option<u64> {
        self.0.over.get()
    }

    /// Whether a field is shown whose tiles can be dropped on targets.
    pub fn set_field(&self, shown: bool) {
        self.0.field.set(shown);
    }
}

/// Makes `content` a place to drop things on; `id` is what [`Drag::target`]
/// and the message of the grip say.
pub fn target<M: 'static>(drag: &Drag, id: u64, content: impl Into<Element<M>>) -> Element<M> {
    let target = Target {
        drag: drag.clone(),
        id,
    };
    Element::with_children(target, vec![content.into()])
}

struct Target {
    drag: Drag,
    id: u64,
}

impl<M: 'static> Widget<M> for Target {
    type State = bool;

    fn update(&self, _: &Self, _: &mut bool, _: &mut UpdateCx<'_>) -> bool {
        false
    }

    fn layout(
        &self,
        _: &mut bool,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        cx.place(&mut children[0], limits, 0, 0)
    }

    fn paint(&self, hovered: &bool, children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
        let shared = &self.drag.0;
        // Another widget holds the pointer while it is here: a tile or a grip.
        let dragging = shared.carrying.get() || (shared.field.get() && !cx.is_hovered());
        if *hovered && dragging {
            let accent = cx.color(Tone::Accent);
            let line = Some((accent, cx.px(2)));
            cx.shape(cx.area(), Chamfer::NONE, accent.with_alpha(40), line);
        }
    }

    fn event(
        &self,
        hovered: &mut bool,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        if let Event::Hover(over) = event {
            *hovered = *over;
            let now = &self.drag.0.over;
            if *over {
                now.set(Some(self.id));
            } else if now.get() == Some(self.id) {
                now.set(None);
            }
            cx.repaint();
        }
    }
}

/// Messages of a [`grip`]. It takes the presses of the left button from the
/// list it is in, so the application selects.
pub struct Grip<M> {
    pub press: Box<dyn Fn(Modifiers) -> M>,
    /// Released without dragging: of several selected things only this counts.
    pub click: M,
    pub open: M,
    /// Dropped on the target with this number.
    pub drop: Box<dyn Fn(u64) -> M>,
}

/// Makes a row of a list something that can be dragged.
pub fn grip<M: Clone + 'static>(
    drag: &Drag,
    content: impl Into<Element<M>>,
    messages: Grip<M>,
) -> Element<M> {
    let handle = Handle {
        drag: drag.clone(),
        messages,
    };
    Element::with_children(handle, vec![content.into()]).cut(Cut::None)
}

struct Handle<M> {
    drag: Drag,
    messages: Grip<M>,
}

#[derive(Default)]
struct HandleState {
    pressed: Option<(i32, i32)>,
    dragging: bool,
}

/// Movement after which a click becomes dragging, logical pixels.
const SLACK: i32 = 5;

impl<M: Clone + 'static> Widget<M> for Handle<M> {
    type State = HandleState;

    fn update(&self, _: &Self, _: &mut HandleState, _: &mut UpdateCx<'_>) -> bool {
        false
    }

    fn layout(
        &self,
        _: &mut HandleState,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        cx.place(&mut children[0], limits, 0, 0)
    }

    fn paint(&self, state: &HandleState, children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
        if state.dragging {
            let line = Some((cx.color(Tone::Accent), cx.theme().scale.hairline()));
            cx.shape(cx.area(), Chamfer::NONE, Color::TRANSPARENT, line);
        }
    }

    fn event(
        &self,
        state: &mut HandleState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let Event::Pointer(p) = event else { return };
        match p.action {
            PointerAction::Down(PointerButton::Left, clicks) => {
                *state = HandleState::default();
                cx.emit((self.messages.press)(p.modifiers));
                if clicks == 2 {
                    cx.emit(self.messages.open.clone());
                } else {
                    state.pressed = Some((p.x, p.y));
                }
                cx.handled();
            }
            PointerAction::Move => {
                let Some((x, y)) = state.pressed else { return };
                if (p.x - x).abs().max((p.y - y).abs()) > cx.px(SLACK) {
                    state.dragging = true;
                    self.drag.0.carrying.set(true);
                }
                if state.dragging {
                    cx.set_cursor(Cursor::Move);
                    cx.repaint();
                }
            }
            PointerAction::Up(PointerButton::Left) => {
                let pressed = state.pressed.take().is_some();
                self.drag.0.carrying.set(false);
                if core::mem::take(&mut state.dragging) {
                    if let Some(target) = self.drag.target() {
                        cx.emit((self.messages.drop)(target));
                    }
                } else if pressed && !p.modifiers.control && !p.modifiers.shift {
                    cx.emit(self.messages.click.clone());
                }
                cx.repaint();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }
}
