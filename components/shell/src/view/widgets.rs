//! Widgets only the desktop needs: things in bars, things that open beside
//! them, and the tabs of the contexts.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::ui::gfx::text::{Align as TextAlign, LayoutOptions};
use synordel_appkit::ui::gfx::{Chamfer, Color, Icon, Rect};
use synordel_appkit::ui::{
    Children, Cursor, Element, Event, EventCx, Focus, Key, LayoutCx, Limits, PaintCx,
    PointerAction, PointerButton, Role, Semantics, Size, TextRole, Tone, UpdateCx, Widget,
};

use crate::state::Anchor;

type OnPlace<M> = Box<dyn Fn(Rect) -> M>;

/// A place in a bar that reacts to the pointer: pressed, asked for its menu,
/// or explained by a label beside the bar.
pub struct Spot<M> {
    label: String,
    selected: bool,
    on_press: Option<OnPlace<M>>,
    on_menu: Option<OnPlace<M>>,
    on_middle: Option<M>,
    on_hover: Option<Box<dyn Fn(Option<Rect>) -> M>>,
}

pub struct SpotBuilder<M> {
    spot: Spot<M>,
    content: Element<M>,
}

/// `label` says what it is, for assistive technology and for the hint.
pub fn spot<M>(content: impl Into<Element<M>>, label: impl Into<String>) -> SpotBuilder<M> {
    SpotBuilder {
        spot: Spot {
            label: label.into(),
            selected: false,
            on_press: None,
            on_menu: None,
            on_middle: None,
            on_hover: None,
        },
        content: content.into(),
    }
}

impl<M> SpotBuilder<M> {
    /// Something of it is open or shown.
    pub fn selected(mut self, selected: bool) -> Self {
        self.spot.selected = selected;
        self
    }

    /// Gets the place on the surface, in device pixels.
    pub fn on_press(mut self, message: impl Fn(Rect) -> M + 'static) -> Self {
        self.spot.on_press = Some(Box::new(message));
        self
    }

    pub fn on_menu(mut self, message: impl Fn(Rect) -> M + 'static) -> Self {
        self.spot.on_menu = Some(Box::new(message));
        self
    }

    pub fn on_middle(mut self, message: M) -> Self {
        self.spot.on_middle = Some(message);
        self
    }

    pub fn on_hover(mut self, message: impl Fn(Option<Rect>) -> M + 'static) -> Self {
        self.spot.on_hover = Some(Box::new(message));
        self
    }
}

impl<M: Clone + 'static> From<SpotBuilder<M>> for Element<M> {
    fn from(builder: SpotBuilder<M>) -> Self {
        Element::with_children(builder.spot, [builder.content].into())
    }
}

impl<M: Clone + 'static> Widget<M> for Spot<M> {
    type State = ();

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
        let tone = match (self.selected, cx.is_pressed(), cx.is_hovered()) {
            (true, ..) => Tone::AccentPlane,
            (_, true, _) => Tone::Line,
            (_, _, true) => Tone::Hover,
            _ => Tone::Transparent,
        };
        if tone != Tone::Transparent {
            let cut = Chamfer::control(cx.px(5));
            cx.shape(cx.area(), cut, cx.color(tone), None);
        }
        cx.children(children);
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        let place = cx.bounds();
        match event {
            Event::Hover(inside) => {
                if let Some(on_hover) = &self.on_hover {
                    cx.emit(on_hover(inside.then_some(place)));
                }
                cx.repaint();
            }
            Event::Pointer(p) => match p.action {
                PointerAction::Down(..) => cx.handled(),
                PointerAction::Up(button) if cx.is_captured() && cx.contains(p.x, p.y) => {
                    let message = match button {
                        PointerButton::Left => self.on_press.as_ref().map(|f| f(place)),
                        PointerButton::Right => self.on_menu.as_ref().map(|f| f(place)),
                        PointerButton::Middle => self.on_middle.clone(),
                        _ => None,
                    };
                    if let Some(message) = message {
                        cx.emit(message);
                    }
                    cx.repaint();
                }
                _ => {}
            },
            Event::Key(key) if !key.modifiers.control && !key.modifiers.alt => {
                let on = match key.key() {
                    Key::Enter | Key::Space => &self.on_press,
                    Key::Menu => &self.on_menu,
                    Key::F(10) if key.modifiers.shift => &self.on_menu,
                    _ => return,
                };
                if let Some(on) = on.as_ref().filter(|_| !key.repeat) {
                    cx.emit(on(place));
                }
                cx.handled();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &()) -> Focus {
        Focus::Inside
    }

    fn shrinks(&self) -> bool {
        false
    }

    fn semantics(&self, _: &()) -> Option<Semantics> {
        let value = if self.selected { "on" } else { "" };
        Some(Semantics::new(Role::Button, self.label.as_str()).value(value))
    }
}

/// Puts something next to what it belongs to, on a surface that covers the
/// whole screen. A press beside it sends `outside`.
pub struct Anchored<M> {
    anchor: Anchor,
    outside: M,
}

pub fn anchored<M: Clone + 'static>(
    content: impl Into<Element<M>>,
    anchor: Anchor,
    outside: M,
) -> Element<M> {
    Element::with_children(Anchored { anchor, outside }, [content.into()].into())
}

impl<M: Clone + 'static> Widget<M> for Anchored<M> {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let all = limits.fit(limits.full_width(0), limits.full_height(0));
        let (margin, gap) = (cx.px(8), cx.px(4));
        let room = Limits::up_to((all.w - 2 * margin).max(0), (all.h - 2 * margin).max(0));
        let content = &mut children[0];
        let size = cx.place(content, room, 0, 0);
        let (x, y) = match self.anchor {
            Anchor::Below(r) => (r.x, r.bottom() + gap),
            Anchor::Beside(r) => (r.right() + gap, r.y),
            Anchor::At(x, y) if y + size.h > all.h - margin && y - size.h > margin => {
                (x, y - size.h)
            }
            Anchor::At(x, y) => (x, y),
        };
        let clamp = |v: i32, size: i32, all: i32| v.min(all - margin - size).max(margin.min(all));
        cx.move_to(content, clamp(x, size.w, all.w), clamp(y, size.h, all.h));
        all
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        // Whatever the content has not handled was beside it.
        if let Event::Pointer(p) = event
            && matches!(p.action, PointerAction::Down(..))
        {
            cx.emit(self.outside.clone());
            cx.handled();
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }
}

/// Stops the pointer: a press on a card is not one beside it.
struct Solid;

/// Plane that belongs to the content completely.
pub fn solid<M: 'static>(content: impl Into<Element<M>>) -> Element<M> {
    Element::with_children(Solid, [content.into()].into())
}

impl<M: 'static> Widget<M> for Solid {
    type State = ();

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
            && matches!(p.action, PointerAction::Down(..) | PointerAction::Wheel(..))
        {
            cx.handled();
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }
}

/// Content in a certain height of the screen, centred, above a veil.
pub struct Raised<M> {
    /// Per cent of the height above it.
    share: i32,
    outside: M,
}

pub fn raised<M: Clone + 'static>(
    content: impl Into<Element<M>>,
    share: i32,
    outside: M,
) -> Element<M> {
    Element::with_children(Raised { share, outside }, [content.into()].into())
}

impl<M: Clone + 'static> Widget<M> for Raised<M> {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let all = limits.fit(limits.full_width(0), limits.full_height(0));
        let margin = cx.px(16);
        let top = (all.h * self.share / 100).max(margin);
        let room = Limits::up_to((all.w - 2 * margin).max(0), (all.h - top - margin).max(0));
        let size = cx.place(&mut children[0], room, 0, 0);
        cx.move_to(&mut children[0], (all.w - size.w) / 2, top);
        all
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        let veil = cx.color(Tone::Canvas).with_alpha(110);
        cx.fill(cx.area(), veil);
        cx.children(children);
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        if let Event::Pointer(p) = event
            && matches!(p.action, PointerAction::Down(..))
        {
            cx.emit(self.outside.clone());
            cx.handled();
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }
}

/// Three parts of a bar. The middle one is in the middle of the bar if there
/// is room, and gives way to the others.
struct Balance {
    gap: i32,
}

pub fn balance<M: 'static>(
    left: impl Into<Element<M>>,
    middle: impl Into<Element<M>>,
    right: impl Into<Element<M>>,
) -> Element<M> {
    Element::with_children(
        Balance { gap: 16 },
        [left.into(), middle.into(), right.into()].into(),
    )
}

/// Smallest room of the title before the tabs give way.
const TITLE: i32 = 140;

impl<M: 'static> Widget<M> for Balance {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let height = limits.full_height(0);
        let all = limits.fit(limits.full_width(0), height);
        let gap = cx.px(self.gap);
        let right = cx.place(&mut children[2], Limits::up_to(all.w, height), 0, 0);
        cx.move_to(&mut children[2], all.w - right.w, (height - right.h) / 2);
        let room = (all.w - right.w - 2 * gap - cx.px(TITLE)).max(0);
        let left = cx.place(&mut children[0], Limits::up_to(room, height), 0, 0);
        let (from, to) = (left.w + gap, all.w - right.w - gap);
        let room = Limits::up_to((to - from).max(0), height);
        let middle = cx.place(&mut children[1], room, 0, 0);
        let x = ((all.w - middle.w) / 2).min(to - middle.w).max(from);
        cx.move_to(&mut children[1], x, (height - middle.h) / 2);
        all
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }
}

/// One name among [`tab_strip`].
#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub key: u64,
    pub name: String,
}

/// What the user does with the tabs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabEvent {
    Choose(u64),
    Menu(u64, Rect),
    Rename(u64, Rect),
    /// To another place among them.
    Move(u64, usize),
    Close(u64),
    Add(Rect),
    /// Those that do not fit.
    More,
}

/// Names of the contexts. They can be dragged; when there is not enough room
/// they become narrower, and the last ones move behind a number.
pub struct TabStrip<M> {
    tabs: Vec<Tab>,
    active: Option<u64>,
    add: String,
    on_event: Box<dyn Fn(TabEvent) -> M>,
}

pub fn tab_strip<M: Clone + 'static>(
    tabs: Vec<Tab>,
    active: Option<u64>,
    add: impl Into<String>,
    on_event: impl Fn(TabEvent) -> M + 'static,
) -> Element<M> {
    Element::new(TabStrip {
        tabs,
        active,
        add: add.into(),
        on_event: Box::new(on_event),
    })
}

/// Logical sizes of a tab.
const TAB_PADDING: i32 = 14;
const TAB_MOST: i32 = 190;
const TAB_LEAST: i32 = 64;
const TAB_ADD: i32 = 32;
const DRAG: i32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    Tab(usize),
    More,
    Add,
}

#[derive(Default)]
pub struct StripState {
    /// Widths of the visible tabs.
    widths: Vec<i32>,
    /// Width of the number of hidden ones.
    more: i32,
    over: Option<Over>,
    pressed: Option<(Over, i32)>,
    /// Tab that follows the pointer, and how far it has come.
    dragged: Option<(usize, i32)>,
}

impl StripState {
    fn start(&self, index: usize) -> i32 {
        self.widths[..index.min(self.widths.len())].iter().sum()
    }

    fn at(&self, x: i32, add: i32) -> Option<Over> {
        let mut start = 0;
        for (index, width) in self.widths.iter().enumerate() {
            if (start..start + width).contains(&x) {
                return Some(Over::Tab(index));
            }
            start += width;
        }
        if (start..start + self.more).contains(&x) {
            return Some(Over::More);
        }
        start += self.more;
        (start..start + add).contains(&x).then_some(Over::Add)
    }

    /// Where the dragged tab would be put down.
    fn target(&self, from: usize, moved: i32) -> usize {
        let middle = self.start(from) + self.widths[from] / 2 + moved;
        let mut start = 0;
        for (index, width) in self.widths.iter().enumerate() {
            start += width;
            if middle < start {
                return index;
            }
        }
        self.widths.len().saturating_sub(1)
    }
}

impl<M: Clone + 'static> TabStrip<M> {
    fn active_index(&self) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| Some(tab.key) == self.active)
    }

    /// Index in `tabs` of a visible place: the active one is always visible.
    fn index(&self, place: usize, shown: usize) -> usize {
        match self.active_index() {
            Some(active) if active >= shown && place + 1 == shown => active,
            _ => place,
        }
    }

    fn send(&self, event: TabEvent, cx: &mut EventCx<'_, M>) {
        cx.emit((self.on_event)(event));
    }

    fn part(&self, state: &StripState, over: Over, cx: &EventCx<'_, M>) -> Rect {
        let all = cx.bounds();
        let (x, width) = match over {
            Over::Tab(index) => (state.start(index), state.widths[index]),
            Over::More => (state.start(usize::MAX), state.more),
            Over::Add => (state.start(usize::MAX) + state.more, cx.px(TAB_ADD)),
        };
        Rect::new(all.x + x, all.y, width, all.h)
    }
}

impl<M: Clone + 'static> Widget<M> for TabStrip<M> {
    type State = StripState;

    fn update(&self, old: &Self, state: &mut StripState, _: &mut UpdateCx<'_>) -> bool {
        if old.tabs != self.tabs {
            // Something else lies below the pointer now.
            (state.pressed, state.dragged, state.over) = (None, None, None);
        }
        old.tabs != self.tabs || old.active != self.active
    }

    fn layout(
        &self,
        state: &mut StripState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let style = cx.theme().text(TextRole::Label);
        let (padding, most, least) = (cx.px(TAB_PADDING), cx.px(TAB_MOST), cx.px(TAB_LEAST));
        let mut natural = Vec::with_capacity(self.tabs.len());
        for tab in &self.tabs {
            let text = cx.text(&tab.name, &style, &LayoutOptions::label(1e6));
            natural.push((text.width() + 2 * padding).clamp(least, most));
        }
        let room = limits.max_w - cx.px(TAB_ADD);
        let mut more = 0;
        let mut shown = natural.len();
        // The widest ones give way first.
        let mut limit = most;
        let width = |limit: i32, shown: usize| -> i32 {
            natural[..shown].iter().map(|w| w.min(&limit)).sum()
        };
        while limit > least && width(limit, shown) > room {
            limit -= 1;
        }
        while shown > 1 && width(limit, shown) + more > room {
            shown -= 1;
            more = cx.px(40);
        }
        let mut widths: Vec<i32> = (0..shown)
            .map(|place| natural[self.index(place, shown)].min(limit))
            .collect();
        if let [only] = &mut widths[..] {
            *only = (*only).min((room - more).max(0));
        }
        let all = widths.iter().sum::<i32>() + more + cx.px(TAB_ADD);
        if !cx.is_measuring() {
            (state.widths, state.more) = (widths, more);
        }
        limits.fit(all, limits.full_height(cx.px(36)))
    }

    fn paint(&self, state: &StripState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let padding = cx.px(TAB_PADDING);
        let shown = state.widths.len();
        let mut order: Vec<usize> = (0..shown).collect();
        // The dragged one is in front.
        if let Some((from, _)) = state.dragged {
            order.retain(|place| *place != from);
            order.push(from);
        }
        let target = state
            .dragged
            .map(|(from, moved)| (from, state.target(from, moved)));
        for place in order {
            let index = self.index(place, shown);
            let Some(tab) = self.tabs.get(index) else {
                continue;
            };
            let mut x = state.start(place);
            let width = state.widths[place];
            let mut lifted = false;
            if let (Some((from, moved)), Some((_, to))) = (state.dragged, target) {
                if place == from {
                    x += moved;
                    lifted = true;
                } else if (from + 1..=to).contains(&place) {
                    x -= state.widths[from];
                } else if (to..from).contains(&place) {
                    x += state.widths[from];
                }
            }
            let active = Some(tab.key) == self.active;
            let part = Rect::new(x, 0, width, area.h);
            let hovered = state.over == Some(Over::Tab(place)) && cx.is_hovered();
            if lifted {
                cx.fill(part, cx.color(Tone::Raised));
            } else if hovered && !active {
                cx.fill(part.inset(0), cx.color(Tone::Hover));
            }
            let tone = match (active, hovered) {
                (false, false) => Tone::TextSecondary,
                _ => Tone::Text,
            };
            let text = Rect::from_edges(x + padding, 0, x + width - padding, area.h);
            cx.label(&tab.name, TextRole::Label, tone, text, TextAlign::Center);
            if active {
                // A 45° mark on the lower edge.
                let (middle, size) = ((x + width / 2) as f32, cx.px(6) as f32);
                let bottom = area.h as f32;
                cx.polygon(
                    &[
                        (middle - size, bottom),
                        (middle, bottom - size),
                        (middle + size, bottom),
                    ],
                    cx.color(Tone::Accent),
                );
                if cx.is_focus_visible() {
                    cx.focus_inside(part, Chamfer::NONE);
                }
            }
        }
        let mut x = state.start(usize::MAX);
        if state.more > 0 {
            let part = Rect::new(x, 0, state.more, area.h);
            if state.over == Some(Over::More) && cx.is_hovered() {
                cx.fill(part, cx.color(Tone::Hover));
            }
            let hidden = alloc::format!("+{}", self.tabs.len() - shown);
            let tone = Tone::TextSecondary;
            cx.label(&hidden, TextRole::Label, tone, part, TextAlign::Center);
            x += state.more;
        }
        let part = Rect::new(x, 0, cx.px(TAB_ADD), area.h);
        let hovered = state.over == Some(Over::Add) && cx.is_hovered();
        if hovered {
            let plate = Rect::new(x + cx.px(2), (area.h - cx.px(28)) / 2, cx.px(28), cx.px(28));
            let cut = Chamfer::control(cx.px(5));
            cx.shape(plate, cut, cx.color(Tone::Hover), None);
        }
        if let Some(icon) = Icon::named("plus") {
            let side = cx.px(16);
            let tone = if hovered {
                Tone::Text
            } else {
                Tone::TextSecondary
            };
            let color: Color = cx.color(tone);
            let (x, y) = (part.x + (part.w - side) / 2, (part.h - side) / 2);
            cx.icon(&icon, x, y, side, color, color);
        }
    }

    fn event(
        &self,
        state: &mut StripState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let shown = state.widths.len();
        let key = |place: usize| self.tabs.get(self.index(place, shown)).map(|tab| tab.key);
        match event {
            Event::Hover(false) => {
                state.over = None;
                cx.repaint();
            }
            Event::Pointer(p) => match p.action {
                PointerAction::Move => {
                    let over = state.at(p.x, cx.px(TAB_ADD));
                    if over != state.over {
                        state.over = over;
                        cx.repaint();
                    }
                    let Some((Over::Tab(from), start)) = state.pressed else {
                        return;
                    };
                    let moved = p.x - start;
                    // Hidden ones have no place that could be seen.
                    if state.more == 0 && (state.dragged.is_some() || moved.abs() > cx.px(DRAG)) {
                        let least = -state.start(from);
                        let most = state.start(usize::MAX) - state.start(from) - state.widths[from];
                        state.dragged = Some((from, moved.clamp(least, most)));
                        cx.set_cursor(Cursor::Move);
                        cx.repaint();
                    }
                }
                PointerAction::Down(button, clicks) => {
                    cx.handled();
                    let Some(over) = state.at(p.x, cx.px(TAB_ADD)) else {
                        return;
                    };
                    if button == PointerButton::Left {
                        state.pressed = Some((over, p.x));
                        // At once, not with the release.
                        if let Over::Tab(place) = over
                            && let Some(key) = key(place)
                        {
                            self.send(TabEvent::Choose(key), cx);
                            if clicks == 2 {
                                state.pressed = None;
                                let part = self.part(state, over, cx);
                                self.send(TabEvent::Rename(key, part), cx);
                            }
                        }
                    } else if let Over::Tab(place) = over
                        && let Some(key) = key(place)
                    {
                        match button {
                            PointerButton::Right => {
                                let part = self.part(state, over, cx);
                                self.send(TabEvent::Menu(key, part), cx);
                            }
                            PointerButton::Middle => self.send(TabEvent::Close(key), cx),
                            _ => {}
                        }
                    }
                }
                PointerAction::Up(PointerButton::Left) => {
                    let dragged = state.dragged.take();
                    let pressed = state.pressed.take();
                    cx.repaint();
                    if let Some((from, moved)) = dragged {
                        let to = state.target(from, moved);
                        if let Some(key) = key(from).filter(|_| to != from) {
                            self.send(TabEvent::Move(key, to), cx);
                        }
                        return;
                    }
                    let over = state.at(p.x, cx.px(TAB_ADD));
                    match pressed {
                        Some((Over::Add, _)) if over == Some(Over::Add) => {
                            let part = self.part(state, Over::Add, cx);
                            self.send(TabEvent::Add(part), cx);
                        }
                        Some((Over::More, _)) if over == Some(Over::More) => {
                            self.send(TabEvent::More, cx);
                        }
                        _ => {}
                    }
                }
                _ => {}
            },
            Event::Key(event) if !event.modifiers.alt => {
                let count = self.tabs.len();
                let Some(active) = self.active_index() else {
                    return;
                };
                let next = match event.key() {
                    Key::Left => active.checked_sub(1),
                    Key::Right => Some(active + 1).filter(|next| *next < count),
                    Key::Menu => {
                        let place = active.min(shown.saturating_sub(1));
                        let part = self.part(state, Over::Tab(place), cx);
                        self.send(TabEvent::Menu(self.tabs[active].key, part), cx);
                        return cx.handled();
                    }
                    _ => return,
                };
                if let Some(next) = next {
                    // With Ctrl the context itself moves.
                    self.send(
                        match event.modifiers.control {
                            true => TabEvent::Move(self.tabs[active].key, next),
                            false => TabEvent::Choose(self.tabs[next].key),
                        },
                        cx,
                    );
                }
                cx.handled();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &StripState) -> Focus {
        Focus::Own
    }

    fn semantics(&self, _: &StripState) -> Option<Semantics> {
        let names: Vec<&str> = self.tabs.iter().map(|tab| tab.name.as_str()).collect();
        let active = self.active_index().map_or("", |index| names[index]);
        let label = names.join(" | ") + " | " + &self.add;
        Some(Semantics::new(Role::Tabs, label).value(active))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_tab_finds_its_place() {
        let state = StripState {
            widths: [100, 60, 80].into(),
            ..StripState::default()
        };
        assert_eq!(state.at(0, 30), Some(Over::Tab(0)));
        assert_eq!(state.at(100, 30), Some(Over::Tab(1)));
        assert_eq!(state.at(240, 30), Some(Over::Add));
        assert_eq!(state.at(270, 30), None);
        assert_eq!(state.target(0, 0), 0);
        assert_eq!(state.target(0, 60), 1);
        assert_eq!(state.target(0, 140), 2);
        assert_eq!(state.target(2, -300), 0);
        assert_eq!(state.target(1, 500), 2);
    }
}
