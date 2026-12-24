//! Dragging objects onto something else in the same window, such as a
//! collection in the sidebar.
//!
//! [`Drag`] is shared by the parts of a view: a [`grip`] is what can be taken,
//! a [`target`] where it can be dropped, and the [`area`] around both follows
//! the pointer. A `field` moves its tiles by itself; while it does, targets
//! notice the pointer too, and the application asks [`Drag::target`] when the
//! tiles have moved.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec;
use core::cell::Cell;

use synordel_appkit::ui::{
    Children, Cursor, Element, Event, EventCx, LayoutCx, Limits, Modifiers, PaintCx, PointerAction,
    PointerButton, Size, Tone, UpdateCx, Widget, gfx::Chamfer,
};

/// What the button of the pointer is doing with a grip.
#[derive(Clone, Copy, Default, PartialEq)]
enum Hold {
    #[default]
    Nothing,
    /// Pressed on this row; where the pointer was seen first since.
    Pressed(usize, Option<(i32, i32)>),
    Dragging,
}

#[derive(Default)]
struct Shared {
    hold: Cell<Hold>,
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
        let dragging =
            shared.hold.get() == Hold::Dragging || (shared.field.get() && !cx.is_hovered());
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

    /// Without that the pointer would be on the list below only. Presses go
    /// on to it.
    fn takes_pointer(&self) -> bool {
        true
    }
}

/// Movement after which a click becomes dragging, logical pixels.
const SLACK: i32 = 5;

/// Makes a row of a list something that can be dragged. It takes the presses
/// of the left button from the list, so the application selects: `press` gets
/// the keys that were held, `open` follows a double click.
pub fn grip<M: Clone + 'static>(
    drag: &Drag,
    row: usize,
    content: impl Into<Element<M>>,
    press: impl Fn(Modifiers) -> M + 'static,
    open: M,
) -> Element<M> {
    let handle = Handle {
        drag: drag.clone(),
        row,
        press: Box::new(press),
        open,
    };
    Element::with_children(handle, vec![content.into()])
}

struct Handle<M> {
    drag: Drag,
    row: usize,
    press: Box<dyn Fn(Modifiers) -> M>,
    open: M,
}

impl<M: Clone + 'static> Widget<M> for Handle<M> {
    type State = ();

    fn update(&self, _: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        false
    }

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        cx.place(&mut children[0], limits, 0, 0)
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        if let Event::Pointer(p) = event
            && let PointerAction::Down(PointerButton::Left, clicks) = p.action
        {
            cx.emit((self.press)(p.modifiers));
            self.drag.0.hold.set(if clicks == 2 {
                cx.emit(self.open.clone());
                Hold::Nothing
            } else {
                Hold::Pressed(self.row, None)
            });
            cx.handled();
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }
}

/// The part of a view in which things are dragged: grips and targets lie in
/// it. `click` gets the row that was released without dragging (of several
/// selected things only this one counts), `dropped` the number of the target.
///
/// The view is made again after every press, and a list makes its rows again
/// then, so no row can follow the pointer until the button is released.
pub fn area<M: Clone + 'static>(
    drag: &Drag,
    content: impl Into<Element<M>>,
    click: impl Fn(usize) -> M + 'static,
    dropped: impl Fn(u64) -> M + 'static,
) -> Element<M> {
    let area = Area {
        drag: drag.clone(),
        click: Box::new(click),
        dropped: Box::new(dropped),
    };
    Element::with_children(area, vec![content.into()])
}

struct Area<M> {
    drag: Drag,
    click: Box<dyn Fn(usize) -> M>,
    dropped: Box<dyn Fn(u64) -> M>,
}

impl<M: Clone + 'static> Widget<M> for Area<M> {
    type State = ();

    fn update(&self, _: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        false
    }

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        cx.place(&mut children[0], limits, 0, 0)
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        let Event::Pointer(p) = event else { return };
        let hold = &self.drag.0.hold;
        match (p.action, hold.get()) {
            (PointerAction::Move, Hold::Pressed(row, None)) => {
                hold.set(Hold::Pressed(row, Some((p.x, p.y))));
            }
            (PointerAction::Move, Hold::Pressed(_, Some((x, y))))
                if (p.x - x).abs().max((p.y - y).abs()) > cx.px(SLACK) =>
            {
                hold.set(Hold::Dragging);
                cx.set_cursor(Cursor::Move);
                cx.repaint();
            }
            (PointerAction::Move, Hold::Dragging) => cx.set_cursor(Cursor::Move),
            (PointerAction::Up(PointerButton::Left), Hold::Pressed(row, _)) => {
                hold.set(Hold::Nothing);
                if !p.modifiers.control && !p.modifiers.shift {
                    cx.emit((self.click)(row));
                }
            }
            (PointerAction::Up(PointerButton::Left), Hold::Dragging) => {
                hold.set(Hold::Nothing);
                if let Some(target) = self.drag.target() {
                    cx.emit((self.dropped)(target));
                }
                cx.repaint();
            }
            _ => {}
        }
    }
}
