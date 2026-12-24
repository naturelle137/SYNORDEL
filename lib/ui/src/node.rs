//! The running interface: widgets with identity, state and position.

use crate::context::{Core, Event, EventCx, LayoutCx, Outbox, PaintCx, UpdateCx};
use crate::element::{AnyWidget, Children, Element, Focus, Length, Limits, Props, Size, UNBOUNDED};
use crate::scene::{Draw, Scene};
use crate::theme::Tone;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::any::Any;
use synordel_gfx::Rect;

/// Identity of a node, never used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub(crate) u64);

/// Sizes remembered per node: rows and columns ask for a few variants.
const MEASURED: usize = 4;

pub struct Node<M> {
    pub(crate) id: NodeId,
    pub(crate) widget: Box<dyn AnyWidget<M>>,
    pub(crate) state: Box<dyn Any>,
    pub(crate) props: Props<M>,
    pub(crate) children: Children<M>,
    /// Outer box relative to the content box of the parent.
    pub(crate) rect: Rect,
    /// From the outer top to the first line of text.
    pub(crate) baseline: Option<i32>,
    /// Limits `rect` and all children were laid out for.
    placed: Option<Limits>,
    measured: [Option<(Limits, Size)>; MEASURED],
    next_measured: usize,
}

fn same_type<M: 'static>(a: &dyn AnyWidget<M>, b: &dyn AnyWidget<M>) -> bool {
    (a as &dyn Any).type_id() == (b as &dyn Any).type_id()
}

impl<M: 'static> Node<M> {
    pub(crate) fn new(element: Element<M>, core: &mut Core) -> Self {
        let id = core.new_id();
        let mut state = element.widget.new_state();
        element
            .widget
            .init(state.as_mut(), &mut UpdateCx { core, node: id });
        if element.props.autofocus {
            core.focus_request = Some(id);
        }
        let children = element.children.into_iter();
        Self {
            id,
            widget: element.widget,
            state,
            props: element.props,
            children: children.map(|child| Node::new(child, core)).collect(),
            rect: Rect::EMPTY,
            baseline: None,
            placed: None,
            measured: [None; MEASURED],
            next_measured: 0,
        }
    }

    /// Whether `element` continues this node.
    pub(crate) fn matches(&self, element: &Element<M>) -> bool {
        self.props.key == element.props.key
            && same_type(self.widget.as_ref(), element.widget.as_ref())
    }

    /// Takes over a new description of the same element. Returns whether the
    /// layout may have changed.
    pub(crate) fn update(&mut self, element: Element<M>, core: &mut Core) -> bool {
        let old = core::mem::replace(&mut self.widget, element.widget);
        let mut cx = UpdateCx {
            core,
            node: self.id,
        };
        let mut dirty = self
            .widget
            .update(old.as_ref(), self.state.as_mut(), &mut cx);
        dirty |= !self.props.same_layout(&element.props);
        self.props = element.props;
        dirty |= reconcile(&mut self.children, element.children, core);
        if dirty {
            self.invalidate();
        }
        dirty
    }

    pub(crate) fn invalidate(&mut self) {
        self.placed = None;
        self.measured = [None; MEASURED];
    }

    // Layout ---------------------------------------------------------------

    /// Limits for the outer box after the own sizes, and the padding.
    fn resolve(&self, limits: Limits, core: &Core) -> (Limits, [i32; 4]) {
        let px = |v: i32| if v >= UNBOUNDED { v } else { core.theme.px(v) };
        let axis = |length: Length, min: i32, max: i32, own_min: i32, own_max: i32| {
            let (mut low, mut high) = (min, max);
            match length {
                Length::Auto => {}
                Length::Fixed(v) => {
                    low = px(v).clamp(min, max);
                    high = low;
                }
                Length::Fill if max < UNBOUNDED => low = max,
                Length::Fill => {}
            }
            // Own limits win over the wish of the parent to stretch.
            high = high.min(px(own_max)).max(px(own_min).min(max));
            low = low.max(px(own_min)).min(high);
            (low, high)
        };
        let p = &self.props;
        let (min_w, max_w) = axis(p.width, limits.min_w, limits.max_w, p.min.0, p.max.0);
        let (min_h, max_h) = axis(p.height, limits.min_h, limits.max_h, p.min.1, p.max.1);
        let limits = Limits {
            min_w,
            max_w,
            min_h,
            max_h,
        };
        (limits, p.padding.map(px))
    }

    fn run_layout(&mut self, limits: Limits, measuring: bool, core: &mut Core) -> Size {
        let (outer, [left, top, right, bottom]) = self.resolve(limits, core);
        let less = |v: i32, by: i32| if v >= UNBOUNDED { v } else { (v - by).max(0) };
        let inner = Limits {
            min_w: less(outer.min_w, left + right),
            max_w: less(outer.max_w, left + right),
            min_h: less(outer.min_h, top + bottom),
            max_h: less(outer.max_h, top + bottom),
        };
        let mut cx = LayoutCx {
            core,
            measuring,
            baseline: None,
        };
        let size = self
            .widget
            .layout(self.state.as_mut(), &mut self.children, inner, &mut cx);
        self.baseline = cx.baseline.map(|b| b + top);
        outer.fit(size.w + left + right, size.h + top + bottom)
    }

    pub(crate) fn measure(&mut self, limits: Limits, core: &mut Core) -> Size {
        if self.placed == Some(limits) {
            return Size {
                w: self.rect.w,
                h: self.rect.h,
            };
        }
        if let Some((_, size)) = self.measured.iter().flatten().find(|(l, _)| *l == limits) {
            return *size;
        }
        let size = self.run_layout(limits, true, core);
        self.measured[self.next_measured] = Some((limits, size));
        self.next_measured = (self.next_measured + 1) % MEASURED;
        size
    }

    pub(crate) fn place(&mut self, limits: Limits, x: i32, y: i32, core: &mut Core) -> Size {
        if self.placed != Some(limits) {
            let size = self.run_layout(limits, false, core);
            self.placed = Some(limits);
            (self.rect.w, self.rect.h) = (size.w, size.h);
        }
        (self.rect.x, self.rect.y) = (x, y);
        Size {
            w: self.rect.w,
            h: self.rect.h,
        }
    }

    /// Content box relative to the content box of the parent.
    pub(crate) fn content(&self, core: &Core) -> Rect {
        let [left, top, right, bottom] = self.props.padding.map(|v| core.theme.px(v));
        Rect::new(
            self.rect.x + left,
            self.rect.y + top,
            (self.rect.w - left - right).max(0),
            (self.rect.h - top - bottom).max(0),
        )
    }

    // Painting -------------------------------------------------------------

    /// Records the node. `origin` is the content corner of the parent.
    pub(crate) fn paint(
        &self,
        core: &mut Core,
        scene: &mut Scene,
        origin: (i32, i32),
        clip: Rect,
        opacity: u8,
    ) {
        let outer = self.rect.translate(origin.0, origin.1);
        if !outer.intersects(&clip) {
            return;
        }
        let props = &self.props;
        if props.background != Tone::Transparent || props.border.is_some() {
            let theme = core.theme;
            let fade = |tone| crate::context::faded(theme.color(tone), opacity);
            let cut = props.chamfer(|v| theme.px(v));
            let draw = match props.border {
                None if props.cut == crate::Cut::None => Draw::Fill(outer, fade(props.background)),
                border => Draw::Shape {
                    rect: outer,
                    cut,
                    fill: fade(props.background),
                    line: fade(border.unwrap_or(Tone::Transparent)),
                    width: border.map_or(0, |_| theme.scale.hairline()),
                },
            };
            scene.push(draw, &clip);
        }
        let content = self.content(core).translate(origin.0, origin.1);
        let inner_clip = if self.widget.clips() {
            clip.intersect(&content)
        } else {
            clip
        };
        let focus = self.widget.focus(self.state.as_ref());
        if core.focus == Some(self.id)
            && core.focus_visible
            && core.surface.focused
            && matches!(focus, Focus::Ring | Focus::Inside)
        {
            core.ring = Some((outer, clip, focus));
        }
        let mut cx = PaintCx {
            core,
            scene,
            origin: (content.x, content.y),
            clip: inner_clip,
            opacity,
            node: self.id,
            size: Size {
                w: content.w,
                h: content.h,
            },
        };
        self.widget
            .paint(self.state.as_ref(), &self.children, &mut cx);
    }

    // Events ---------------------------------------------------------------

    fn hittable(&self) -> bool {
        self.widget.takes_pointer()
            || self.props.background != Tone::Transparent
            || self.props.tooltip.is_some()
            || self.props.context.is_some()
    }

    /// Finds the topmost node at a point relative to the content box of the
    /// parent; `path` receives the child indices from the inside out.
    pub(crate) fn hit(&self, x: i32, y: i32, core: &Core, path: &mut Vec<usize>) -> bool {
        let inside = self.rect.contains(x, y);
        let content = self.content(core);
        let state = self.state.as_ref();
        if inside
            && self
                .widget
                .claims_pointer(state, x - content.x, y - content.y)
        {
            return true;
        }
        if !self.widget.clips() || content.contains(x, y) {
            for (i, child) in self.children.iter().enumerate().rev() {
                if child.hit(x - content.x, y - content.y, core, path) {
                    path.push(i);
                    return true;
                }
            }
        }
        inside && self.hittable()
    }

    /// Child indices from the outside in.
    pub(crate) fn path_to(&self, id: NodeId, path: &mut Vec<usize>) -> bool {
        if self.id == id {
            return true;
        }
        for (i, child) in self.children.iter().enumerate() {
            path.push(i);
            if child.path_to(id, path) {
                return true;
            }
            path.pop();
        }
        false
    }

    pub(crate) fn at(&self, path: &[usize]) -> Option<&Node<M>> {
        path.iter().try_fold(self, |node, &i| node.children.get(i))
    }

    /// Outer box in the coordinates of the parent of `self`.
    pub(crate) fn rect_at(&self, path: &[usize], core: &Core) -> Option<Rect> {
        let Some((&next, rest)) = path.split_first() else {
            return Some(self.rect);
        };
        let content = self.content(core);
        let rect = self.children.get(next)?.rect_at(rest, core)?;
        Some(rect.translate(content.x, content.y))
    }

    /// Hands `event` to the node at `path` and then to its ancestors.
    /// `origin` is the content corner of the parent on the surface.
    pub(crate) fn dispatch(
        &mut self,
        path: &[usize],
        origin: (i32, i32),
        event: &Event<'_>,
        bubble: bool,
        core: &mut Core,
        out: &mut Outbox<M>,
    ) {
        let content = self.content(core).translate(origin.0, origin.1);
        let mut inner_relayout = false;
        if let Some((&next, rest)) = path.split_first() {
            let Some(child) = self.children.get_mut(next) else {
                return;
            };
            child.dispatch(rest, (content.x, content.y), event, bubble, core, out);
            inner_relayout = out.relayout;
            if out.handler.is_some() || !bubble {
                if inner_relayout {
                    self.invalidate();
                }
                return;
            }
        }
        let mut cx = EventCx {
            core,
            out,
            node: self.id,
            rect: content,
        };
        let event = event.relative_to(content.x, content.y);
        self.widget
            .event(self.state.as_mut(), &mut self.children, &event, &mut cx);
        if inner_relayout || cx.out.relayout {
            self.invalidate();
        }
    }

    /// Scrolls all ancestors of the node at `path` so that `rect`, relative
    /// to its content box, is visible. Returns it relative to the parent.
    pub(crate) fn reveal(
        &mut self,
        path: &[usize],
        rect: Rect,
        core: &mut Core,
        out: &mut Outbox<M>,
    ) -> Rect {
        let content = self.content(core);
        let mut rect = rect;
        if let Some((&next, rest)) = path.split_first() {
            let Some(child) = self.children.get_mut(next) else {
                return rect;
            };
            rect = child.reveal(rest, rect, core, out);
            let mut cx = EventCx {
                core,
                out,
                node: self.id,
                rect: content,
            };
            rect = self
                .widget
                .reveal(self.state.as_mut(), &mut self.children, rect, &mut cx);
            if cx.out.relayout {
                self.invalidate();
            }
        }
        rect.translate(content.x, content.y)
    }

    /// Where a menu opened by key belongs, relative to the outer corner.
    pub(crate) fn menu_anchor(&self, core: &Core) -> Option<Rect> {
        let content = self.content(core);
        let anchor = self.widget.menu_anchor(self.state.as_ref())?;
        Some(anchor.translate(content.x - self.rect.x, content.y - self.rect.y))
    }

    pub(crate) fn contains_focusable(&self) -> bool {
        self.widget.focus(self.state.as_ref()) != Focus::None
            || self.children.iter().any(Node::contains_focusable)
    }

    /// Calls `visit` for all nodes in reading order, with their position.
    pub(crate) fn visit<'n>(
        &'n self,
        origin: (i32, i32),
        core: &Core,
        visit: &mut dyn FnMut(&'n Node<M>, Rect),
    ) {
        visit(self, self.rect.translate(origin.0, origin.1));
        let content = self.content(core).translate(origin.0, origin.1);
        for child in &self.children {
            child.visit((content.x, content.y), core, visit);
        }
    }
}

/// Matches `new` with the running children: by key, and in order by type for
/// those without one. Returns whether the layout may have changed.
pub(crate) fn reconcile<M: 'static>(
    nodes: &mut Children<M>,
    new: Vec<Element<M>>,
    core: &mut Core,
) -> bool {
    // The usual case without any change of structure.
    if nodes.len() == new.len() && nodes.iter().zip(&new).all(|(n, e)| n.matches(e)) {
        return nodes
            .iter_mut()
            .zip(new)
            .fold(false, |dirty, (n, e)| n.update(e, core) | dirty);
    }
    let mut old: Vec<Option<Node<M>>> = core::mem::take(nodes).into_iter().map(Some).collect();
    let mut start = 0;
    for element in new {
        while old.get(start).is_some_and(Option::is_none) {
            start += 1;
        }
        let found = old
            .iter_mut()
            .skip(start)
            .find(|slot| slot.as_ref().is_some_and(|n| n.matches(&element)))
            .and_then(Option::take);
        nodes.push(match found {
            Some(mut node) => {
                node.update(element, core);
                node
            }
            None => Node::new(element, core),
        });
    }
    true
}
