//! Children in front of each other, and children that flow into lines.

use crate::element::{Align, Children, Element, Limits, Size, UNBOUNDED, Widget};
use crate::{LayoutCx, PaintCx, UpdateCx};
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq)]
struct StackLayout;

pub struct Stack<M> {
    children: Vec<Element<M>>,
}

/// Children above each other; the last one is in front. Children fill the
/// stack; with `.align(…)` they keep their size and sit at the start, the
/// centre or the end of both directions.
pub fn stack<M: 'static>(children: impl IntoIterator<Item = Element<M>>) -> Stack<M> {
    Stack {
        children: children.into_iter().collect(),
    }
}

impl<M: 'static> Stack<M> {
    pub fn push(mut self, child: impl Into<Element<M>>) -> Self {
        self.children.push(child.into());
        self
    }

    /// Adds the child if there is one, for example an open dialog.
    pub fn push_some(mut self, child: Option<impl Into<Element<M>>>) -> Self {
        self.children.extend(child.map(Into::into));
        self
    }
}

impl<M: 'static> From<Stack<M>> for Element<M> {
    fn from(stack: Stack<M>) -> Self {
        Element::with_children(StackLayout, stack.children)
    }
}

impl<M: 'static> Widget<M> for StackLayout {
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
        let loose = Limits::up_to(limits.max_w, limits.max_h);
        let (mut w, mut h) = (0, 0);
        for child in children.iter_mut() {
            let size = cx.measure(child, loose);
            (w, h) = (w.max(size.w), h.max(size.h));
        }
        let size = limits.fit(w, h);
        for child in children {
            let align = child.props.align.unwrap_or(Align::Stretch);
            let limits = match align {
                Align::Stretch => Limits::exactly(size.w, size.h),
                _ => Limits::up_to(size.w, size.h),
            };
            let own = cx.place(child, limits, 0, 0);
            let (free_w, free_h) = (size.w - own.w, size.h - own.h);
            match align {
                Align::Center => cx.move_to(child, free_w / 2, free_h / 2),
                Align::End => cx.move_to(child, free_w, free_h),
                _ => {}
            }
        }
        size
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct WrapLayout {
    gap: i32,
    line_gap: i32,
}

pub struct Wrap<M> {
    layout: WrapLayout,
    children: Vec<Element<M>>,
}

/// Children next to each other, continued on the next line when the width is
/// used up. For tags and groups of buttons.
pub fn wrap<M: 'static>(children: impl IntoIterator<Item = Element<M>>) -> Wrap<M> {
    Wrap {
        layout: WrapLayout {
            gap: 8,
            line_gap: 8,
        },
        children: children.into_iter().collect(),
    }
}

impl<M: 'static> Wrap<M> {
    pub fn gap(mut self, gap: i32) -> Self {
        (self.layout.gap, self.layout.line_gap) = (gap, gap);
        self
    }

    pub fn line_gap(mut self, gap: i32) -> Self {
        self.layout.line_gap = gap;
        self
    }
}

impl<M: 'static> From<Wrap<M>> for Element<M> {
    fn from(wrap: Wrap<M>) -> Self {
        Element::with_children(wrap.layout, wrap.children)
    }
}

impl<M: 'static> Widget<M> for WrapLayout {
    type State = ();

    fn update(&self, old: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        self != old
    }

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let (gap, line_gap) = (cx.px(self.gap), cx.px(self.line_gap));
        let loose = Limits::up_to(limits.max_w, UNBOUNDED);
        let (mut x, mut y, mut width) = (0, 0, 0);
        let mut start = 0;
        let mut height = 0;
        let mut positions: Vec<(i32, i32, Size)> = Vec::with_capacity(children.len());
        // Children of one line are centred on it.
        let centre = |line: &mut [(i32, i32, Size)], height: i32| {
            for (_, y, size) in line {
                *y += (height - size.h) / 2;
            }
        };
        for child in children.iter_mut() {
            let size = cx.measure(child, loose);
            if x > 0 && x + size.w > limits.max_w {
                centre(&mut positions[start..], height);
                start = positions.len();
                y += height + line_gap;
                (x, height) = (0, 0);
            }
            positions.push((x, y, size));
            width = width.max(x + size.w);
            height = height.max(size.h);
            x += size.w + gap;
        }
        centre(&mut positions[start..], height);
        for (child, (x, y, _)) in children.iter_mut().zip(positions) {
            cx.place(child, loose, x, y);
        }
        limits.fit(width, y + height)
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }
}
