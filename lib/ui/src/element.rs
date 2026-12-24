//! Elements: the description of the interface that a view returns.

use crate::context::{EventCx, LayoutCx, PaintCx, UpdateCx};
use crate::input::Shortcut;
use crate::node::Node;
use crate::theme::Tone;
use crate::widgets::menu::Menu;
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::Any;
use synordel_gfx::{Chamfer, Rect};

/// Upper limit of a direction without one.
pub const UNBOUNDED: i32 = 1 << 28;

/// Smallest and largest size a widget may take, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub min_w: i32,
    pub max_w: i32,
    pub min_h: i32,
    pub max_h: i32,
}

impl Limits {
    pub const fn up_to(max_w: i32, max_h: i32) -> Self {
        Self {
            min_w: 0,
            max_w,
            min_h: 0,
            max_h,
        }
    }

    pub const fn exactly(w: i32, h: i32) -> Self {
        Self {
            min_w: w,
            max_w: w,
            min_h: h,
            max_h: h,
        }
    }

    pub fn fit(&self, w: i32, h: i32) -> Size {
        Size {
            w: w.min(self.max_w).max(self.min_w),
            h: h.min(self.max_h).max(self.min_h),
        }
    }

    /// The whole width if there is a limit, otherwise `natural`.
    pub fn full_width(&self, natural: i32) -> i32 {
        if self.max_w < UNBOUNDED {
            self.max_w
        } else {
            natural.max(self.min_w)
        }
    }

    pub fn full_height(&self, natural: i32) -> i32 {
        if self.max_h < UNBOUNDED {
            self.max_h
        } else {
            natural.max(self.min_h)
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub w: i32,
    pub h: i32,
}

/// Name of an element among its siblings. State such as scroll positions and
/// selections follows the key when the order changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Number(u64),
    Name(String),
}

impl From<u64> for Key {
    fn from(n: u64) -> Self {
        Self::Number(n)
    }
}

impl From<usize> for Key {
    fn from(n: usize) -> Self {
        Self::Number(n as u64)
    }
}

impl From<&str> for Key {
    fn from(name: &str) -> Self {
        Self::Name(name.into())
    }
}

/// Position across the direction of a row or column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
    /// Fills the direction.
    #[default]
    Stretch,
    /// Rows: texts of different size stand on one line.
    Baseline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Length {
    /// As large as the content.
    #[default]
    Auto,
    /// Logical pixels.
    Fixed(i32),
    /// All that is offered.
    Fill,
}

/// 45° cut of the corners.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cut {
    #[default]
    None,
    /// Top left and bottom right, 5 px.
    Control,
    /// Top left, 12 px.
    Window,
}

/// What the right button and the menu key do.
pub(crate) enum ContextMenu<M> {
    Here(Rc<dyn Fn() -> Menu<M>>),
    Asked(Rc<dyn Fn(i32, i32) -> M>),
}

impl<M> Clone for ContextMenu<M> {
    fn clone(&self) -> Self {
        match self {
            ContextMenu::Here(menu) => ContextMenu::Here(menu.clone()),
            ContextMenu::Asked(message) => ContextMenu::Asked(message.clone()),
        }
    }
}

/// Layout, look and behaviour every element can have.
pub(crate) struct Props<M> {
    pub key: Option<Key>,
    pub id: Option<&'static str>,
    pub width: Length,
    pub height: Length,
    pub min: (i32, i32),
    pub max: (i32, i32),
    pub grow: u16,
    pub shrink: Option<bool>,
    pub align: Option<Align>,
    /// left, top, right, bottom
    pub padding: [i32; 4],
    pub background: Tone,
    pub border: Option<Tone>,
    pub cut: Cut,
    pub tooltip: Option<String>,
    pub context: Option<ContextMenu<M>>,
    pub shortcuts: Vec<(Shortcut, M)>,
    pub autofocus: bool,
}

impl<M> Default for Props<M> {
    fn default() -> Self {
        Self {
            key: None,
            id: None,
            width: Length::Auto,
            height: Length::Auto,
            min: (0, 0),
            max: (UNBOUNDED, UNBOUNDED),
            grow: 0,
            shrink: None,
            align: None,
            padding: [0; 4],
            background: Tone::Transparent,
            border: None,
            cut: Cut::None,
            tooltip: None,
            context: None,
            shortcuts: Vec::new(),
            autofocus: false,
        }
    }
}

impl<M> Props<M> {
    /// Whether both lead to the same layout around the same content.
    pub fn same_layout(&self, o: &Self) -> bool {
        self.width == o.width
            && self.height == o.height
            && self.min == o.min
            && self.max == o.max
            && self.grow == o.grow
            && self.shrink == o.shrink
            && self.align == o.align
            && self.padding == o.padding
    }

    pub fn chamfer(&self, px: impl Fn(i32) -> i32) -> Chamfer {
        use crate::theme::size::{CUT, WINDOW_CUT};
        match self.cut {
            Cut::None => Chamfer::NONE,
            Cut::Control => Chamfer::control(px(CUT)),
            Cut::Window => Chamfer::window(px(WINDOW_CUT)),
        }
    }
}

/// How a widget takes part in keyboard navigation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    /// Not reachable.
    #[default]
    None,
    /// The toolkit draws the ring around it.
    Ring,
    /// The toolkit draws the ring just inside its edge.
    Inside,
    /// The widget shows the focus itself.
    Own,
}

/// Meaning of a widget for tests, assistive technology and agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Text,
    Button,
    Toggle,
    Checkbox,
    Choice,
    Slider,
    TextField,
    Editor,
    List,
    Table,
    Tree,
    Tabs,
    Menu,
    Dialog,
    Progress,
    Chart,
    Image,
    Field,
    Timeline,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Semantics {
    pub role: Role,
    pub label: String,
    /// Current value in words, for example `on` or `42`.
    pub value: String,
    pub enabled: bool,
}

impl Semantics {
    pub fn new(role: Role, label: impl Into<String>) -> Self {
        Self {
            role,
            label: label.into(),
            value: String::new(),
            enabled: true,
        }
    }

    pub fn value(self, value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            ..self
        }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }
}

/// Children of a widget in the running interface.
pub type Children<M> = Vec<Node<M>>;

/// Behaviour behind an element. The widget itself is replaced by every new
/// view; what must survive lives in `State`.
///
/// Positions and sizes are device pixels relative to the content box, which
/// is the element without its padding.
pub trait Widget<M: 'static>: Sized + 'static {
    type State: Default + 'static;

    /// The element appeared.
    fn init(&self, _state: &mut Self::State, _cx: &mut UpdateCx<'_>) {}

    /// A new view replaced `old` by `self`. Returns whether the size or the
    /// position of children may be different now; `true` is always correct.
    fn update(&self, _old: &Self, _state: &mut Self::State, _cx: &mut UpdateCx<'_>) -> bool {
        true
    }

    /// Chooses a size within `limits` and places the children. While
    /// `cx.is_measuring()` only the returned size counts.
    fn layout(
        &self,
        state: &mut Self::State,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size;

    fn paint(&self, state: &Self::State, children: &Children<M>, cx: &mut PaintCx<'_>);

    /// Events go to the innermost element first and then outwards until one
    /// calls `cx.handled()`.
    fn event(
        &self,
        _state: &mut Self::State,
        _children: &mut Children<M>,
        _event: &crate::context::Event<'_>,
        _cx: &mut EventCx<'_, M>,
    ) {
    }

    /// Scrolls so that `rect` is visible, returns where it is afterwards.
    fn reveal(
        &self,
        _state: &mut Self::State,
        _children: &mut Children<M>,
        rect: Rect,
        _cx: &mut EventCx<'_, M>,
    ) -> Rect {
        rect
    }

    /// Whether the pointer reaches this widget or falls through its gaps.
    fn takes_pointer(&self) -> bool {
        false
    }

    /// Whether the widget wants the pointer at `x`, `y` for itself although a
    /// child is there, for example for a scrollbar.
    fn claims_pointer(&self, _state: &Self::State, _x: i32, _y: i32) -> bool {
        false
    }

    /// Whether children are cut at the content box.
    fn clips(&self) -> bool {
        false
    }

    fn focus(&self, _state: &Self::State) -> Focus {
        Focus::None
    }

    /// Part of the widget a context menu belongs to when it is opened by key,
    /// for example the current row.
    fn menu_anchor(&self, _state: &Self::State) -> Option<Rect> {
        None
    }

    /// Whether a row or column may make it smaller than its natural size.
    fn shrinks(&self) -> bool {
        true
    }

    /// Whether it keeps input from everything outside of it.
    fn modal(&self) -> bool {
        false
    }

    fn semantics(&self, _state: &Self::State) -> Option<Semantics> {
        None
    }
}

/// Object-safe form of [`Widget`] with the state type erased.
pub(crate) trait AnyWidget<M>: Any {
    fn new_state(&self) -> Box<dyn Any>;
    fn init(&self, state: &mut dyn Any, cx: &mut UpdateCx<'_>);
    fn update(&self, old: &dyn AnyWidget<M>, state: &mut dyn Any, cx: &mut UpdateCx<'_>) -> bool;
    fn layout(
        &self,
        state: &mut dyn Any,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size;
    fn paint(&self, state: &dyn Any, children: &Children<M>, cx: &mut PaintCx<'_>);
    fn event(
        &self,
        state: &mut dyn Any,
        children: &mut Children<M>,
        event: &crate::context::Event<'_>,
        cx: &mut EventCx<'_, M>,
    );
    fn reveal(
        &self,
        state: &mut dyn Any,
        children: &mut Children<M>,
        rect: Rect,
        cx: &mut EventCx<'_, M>,
    ) -> Rect;
    fn takes_pointer(&self) -> bool;
    fn claims_pointer(&self, state: &dyn Any, x: i32, y: i32) -> bool;
    fn clips(&self) -> bool;
    fn focus(&self, state: &dyn Any) -> Focus;
    fn menu_anchor(&self, state: &dyn Any) -> Option<Rect>;
    fn shrinks(&self) -> bool;
    fn modal(&self) -> bool;
    fn semantics(&self, state: &dyn Any) -> Option<Semantics>;
}

const STATE: &str = "a node keeps the state type of its widget";

fn state<S: 'static>(state: &dyn Any) -> &S {
    state.downcast_ref().expect(STATE)
}

fn state_mut<S: 'static>(state: &mut dyn Any) -> &mut S {
    state.downcast_mut().expect(STATE)
}

impl<M: 'static, W: Widget<M>> AnyWidget<M> for W {
    fn new_state(&self) -> Box<dyn Any> {
        Box::new(W::State::default())
    }

    fn init(&self, state: &mut dyn Any, cx: &mut UpdateCx<'_>) {
        Widget::init(self, state_mut(state), cx)
    }

    fn update(&self, old: &dyn AnyWidget<M>, state: &mut dyn Any, cx: &mut UpdateCx<'_>) -> bool {
        match (old as &dyn Any).downcast_ref::<W>() {
            Some(old) => Widget::update(self, old, state_mut(state), cx),
            None => true,
        }
    }

    fn layout(
        &self,
        state: &mut dyn Any,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        Widget::layout(self, state_mut(state), children, limits, cx)
    }

    fn paint(&self, s: &dyn Any, children: &Children<M>, cx: &mut PaintCx<'_>) {
        Widget::paint(self, state(s), children, cx)
    }

    fn event(
        &self,
        state: &mut dyn Any,
        children: &mut Children<M>,
        event: &crate::context::Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        Widget::event(self, state_mut(state), children, event, cx)
    }

    fn reveal(
        &self,
        state: &mut dyn Any,
        children: &mut Children<M>,
        rect: Rect,
        cx: &mut EventCx<'_, M>,
    ) -> Rect {
        Widget::reveal(self, state_mut(state), children, rect, cx)
    }

    fn takes_pointer(&self) -> bool {
        Widget::takes_pointer(self)
    }

    fn claims_pointer(&self, s: &dyn Any, x: i32, y: i32) -> bool {
        Widget::claims_pointer(self, state(s), x, y)
    }

    fn clips(&self) -> bool {
        Widget::clips(self)
    }

    fn focus(&self, s: &dyn Any) -> Focus {
        Widget::focus(self, state(s))
    }

    fn menu_anchor(&self, s: &dyn Any) -> Option<Rect> {
        Widget::menu_anchor(self, state(s))
    }

    fn shrinks(&self) -> bool {
        Widget::shrinks(self)
    }

    fn modal(&self) -> bool {
        Widget::modal(self)
    }

    fn semantics(&self, s: &dyn Any) -> Option<Semantics> {
        Widget::semantics(self, state(s))
    }
}

/// One part of the interface, sending messages of type `M`.
pub struct Element<M> {
    pub(crate) widget: Box<dyn AnyWidget<M>>,
    pub(crate) props: Props<M>,
    pub(crate) children: Vec<Element<M>>,
}

impl<M: 'static> Element<M> {
    pub fn new(widget: impl Widget<M>) -> Self {
        Self::with_children(widget, Vec::new())
    }

    pub fn with_children(widget: impl Widget<M>, children: Vec<Element<M>>) -> Self {
        Self {
            widget: Box::new(widget),
            props: Props::default(),
            children,
        }
    }
}

/// Settings shared by all elements. Lengths are logical pixels.
///
/// ```ignore
/// col![text("Name"), text_field(&self.name).width(240)].gap(8).padding(16)
/// ```
pub trait ElementExt<M: 'static>: Into<Element<M>> {
    fn element(self) -> Element<M> {
        self.into()
    }

    /// Identity among the siblings, for lists that change.
    fn key(self, key: impl Into<Key>) -> Element<M> {
        with(self, |p| p.key = Some(key.into()))
    }

    /// Name for [`crate::Task::focus`]; unique in the view.
    fn id(self, id: &'static str) -> Element<M> {
        with(self, |p| p.id = Some(id))
    }

    fn width(self, width: i32) -> Element<M> {
        with(self, |p| p.width = Length::Fixed(width))
    }

    fn height(self, height: i32) -> Element<M> {
        with(self, |p| p.height = Length::Fixed(height))
    }

    fn size(self, width: i32, height: i32) -> Element<M> {
        self.width(width).height(height)
    }

    fn fill_width(self) -> Element<M> {
        with(self, |p| p.width = Length::Fill)
    }

    fn fill_height(self) -> Element<M> {
        with(self, |p| p.height = Length::Fill)
    }

    fn fill(self) -> Element<M> {
        self.fill_width().fill_height()
    }

    fn min_width(self, width: i32) -> Element<M> {
        with(self, |p| p.min.0 = width)
    }

    fn min_height(self, height: i32) -> Element<M> {
        with(self, |p| p.min.1 = height)
    }

    fn max_width(self, width: i32) -> Element<M> {
        with(self, |p| p.max.0 = width)
    }

    fn max_height(self, height: i32) -> Element<M> {
        with(self, |p| p.max.1 = height)
    }

    /// Share of the free space in the direction of the row or column.
    fn grow(self, share: u16) -> Element<M> {
        with(self, |p| p.grow = share)
    }

    /// Whether it gives up space when a row or column is too narrow.
    fn shrink(self, shrink: bool) -> Element<M> {
        with(self, |p| p.shrink = Some(shrink))
    }

    /// Overrides the alignment of the surrounding row, column or stack.
    fn align(self, align: Align) -> Element<M> {
        with(self, |p| p.align = Some(align))
    }

    fn padding(self, all: i32) -> Element<M> {
        with(self, |p| p.padding = [all; 4])
    }

    /// Horizontal and vertical padding.
    fn padding_xy(self, x: i32, y: i32) -> Element<M> {
        with(self, |p| p.padding = [x, y, x, y])
    }

    /// Left, top, right, bottom.
    fn padding_each(self, left: i32, top: i32, right: i32, bottom: i32) -> Element<M> {
        with(self, |p| p.padding = [left, top, right, bottom])
    }

    fn background(self, tone: Tone) -> Element<M> {
        with(self, |p| p.background = tone)
    }

    /// Line along the inside of the edge.
    fn border(self, tone: Tone) -> Element<M> {
        with(self, |p| p.border = Some(tone))
    }

    fn cut(self, cut: Cut) -> Element<M> {
        with(self, |p| p.cut = cut)
    }

    /// Raised plane with a line: a card.
    fn card(self) -> Element<M> {
        with(self, |p| {
            p.background = Tone::Raised;
            p.border = Some(Tone::Line);
            p.cut = Cut::Control;
        })
    }

    /// Explanation after the pointer rested on it.
    fn tooltip(self, text: impl Into<String>) -> Element<M> {
        with(self, |p| p.tooltip = Some(text.into()))
    }

    /// Menu for the right button and the menu key.
    fn context_menu(self, menu: impl Fn() -> Menu<M> + 'static) -> Element<M> {
        with(self, |p| p.context = Some(ContextMenu::Here(Rc::new(menu))))
    }

    /// Instead of a menu of its own: tells the application where one is wanted,
    /// in device pixels of the surface. For surfaces that lie below others.
    fn on_context_menu(self, message: impl Fn(i32, i32) -> M + 'static) -> Element<M> {
        with(self, |p| {
            p.context = Some(ContextMenu::Asked(Rc::new(message)));
        })
    }

    /// Sends `message` when the keys are pressed and the focused widget has
    /// no own use for them.
    fn shortcut(self, shortcut: Shortcut, message: M) -> Element<M> {
        with(self, |p| p.shortcuts.push((shortcut, message)))
    }

    /// Takes the focus when it appears.
    fn autofocus(self) -> Element<M> {
        with(self, |p| p.autofocus = true)
    }
}

fn with<M>(element: impl Into<Element<M>>, change: impl FnOnce(&mut Props<M>)) -> Element<M> {
    let mut element = element.into();
    change(&mut element.props);
    element
}

impl<M: 'static, T: Into<Element<M>>> ElementExt<M> for T {}
