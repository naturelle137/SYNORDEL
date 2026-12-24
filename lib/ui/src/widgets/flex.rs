//! Rows and columns.

use crate::element::{
    Align, Children, Element, ElementExt, Length, Limits, Size, UNBOUNDED, Widget,
};
use crate::theme::Tone;
use crate::{LayoutCx, PaintCx};
use alloc::vec::Vec;

/// Distribution of free space in the direction of the row or column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    /// First and last child at the edges, equal gaps between.
    Between,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, PartialEq)]
struct FlexLayout {
    axis: Axis,
    gap: i32,
    align: Align,
    justify: Justify,
}

pub struct Flex<M> {
    layout: FlexLayout,
    children: Vec<Element<M>>,
}

/// Children next to each other, vertically centred. See also the macro
/// [`row!`](crate::row!).
pub fn row<M: 'static>(children: impl IntoIterator<Item = Element<M>>) -> Flex<M> {
    Flex::new(Axis::Horizontal, Align::Center, children)
}

/// Children below each other, all of the same width. See also the macro
/// [`col!`](crate::col!).
pub fn column<M: 'static>(children: impl IntoIterator<Item = Element<M>>) -> Flex<M> {
    Flex::new(Axis::Vertical, Align::Stretch, children)
}

impl<M: 'static> Flex<M> {
    fn new(axis: Axis, align: Align, children: impl IntoIterator<Item = Element<M>>) -> Self {
        Self {
            layout: FlexLayout {
                axis,
                gap: 0,
                align,
                justify: Justify::Start,
            },
            children: children.into_iter().collect(),
        }
    }

    /// Space between the children.
    pub fn gap(mut self, gap: i32) -> Self {
        self.layout.gap = gap;
        self
    }

    /// Position of the children across the direction.
    pub fn align_items(mut self, align: Align) -> Self {
        self.layout.align = align;
        self
    }

    pub fn justify(mut self, justify: Justify) -> Self {
        self.layout.justify = justify;
        self
    }

    pub fn push(mut self, child: impl Into<Element<M>>) -> Self {
        self.children.push(child.into());
        self
    }

    /// Adds the child if there is one.
    pub fn push_some(mut self, child: Option<impl Into<Element<M>>>) -> Self {
        self.children.extend(child.map(Into::into));
        self
    }

    pub fn extend(mut self, children: impl IntoIterator<Item = Element<M>>) -> Self {
        self.children.extend(children);
        self
    }
}

impl<M: 'static> From<Flex<M>> for Element<M> {
    fn from(flex: Flex<M>) -> Self {
        Element::with_children(flex.layout, flex.children)
    }
}

impl Axis {
    fn main(self, size: Size) -> i32 {
        match self {
            Self::Horizontal => size.w,
            Self::Vertical => size.h,
        }
    }

    fn cross(self, size: Size) -> i32 {
        match self {
            Self::Horizontal => size.h,
            Self::Vertical => size.w,
        }
    }

    /// Limits from (min, max) in both directions.
    fn limits(self, main: (i32, i32), cross: (i32, i32)) -> Limits {
        let (w, h) = match self {
            Self::Horizontal => (main, cross),
            Self::Vertical => (cross, main),
        };
        Limits {
            min_w: w.0,
            max_w: w.1,
            min_h: h.0,
            max_h: h.1,
        }
    }
}

/// Reduces the largest of `sizes` first until they fit into `space`: short
/// labels stay whole while long ones are cut. `None` = must not shrink.
fn level(sizes: &mut [(i32, bool)], space: i32) {
    let fixed: i64 = sizes.iter().filter(|s| !s.1).map(|s| s.0 as i64).sum();
    let mut order: Vec<i32> = sizes.iter().filter(|s| s.1).map(|s| s.0).collect();
    order.sort_unstable();
    let mut left = (space as i64 - fixed).max(0);
    let mut count = order.len() as i64;
    let mut limit = i32::MAX;
    for size in order {
        if size as i64 * count > left {
            limit = (left / count) as i32;
            break;
        }
        left -= size as i64;
        count -= 1;
    }
    for size in sizes.iter_mut().filter(|s| s.1) {
        size.0 = size.0.min(limit);
    }
}

impl<M: 'static> Widget<M> for FlexLayout {
    type State = ();

    fn update(&self, old: &Self, _: &mut (), _: &mut crate::UpdateCx<'_>) -> bool {
        self != old
    }

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let axis = self.axis;
        let (main, cross) = match axis {
            Axis::Horizontal => ((limits.min_w, limits.max_w), (limits.min_h, limits.max_h)),
            Axis::Vertical => ((limits.min_h, limits.max_h), (limits.min_w, limits.max_w)),
        };
        let gap = cx.px(self.gap);
        let gaps = gap * (children.len() as i32 - 1).max(0);
        let bounded = main.1 < UNBOUNDED;
        let space = if bounded {
            (main.1 - gaps).max(0)
        } else {
            UNBOUNDED
        };
        // A known width is passed on, so that texts wrap in it.
        let stretch = |child: &crate::Node<M>| {
            let own = match axis {
                Axis::Horizontal => child.props.height,
                Axis::Vertical => child.props.width,
            };
            child.props.align.unwrap_or(self.align) == Align::Stretch && own == Length::Auto
        };
        let across = |child: &crate::Node<M>| {
            if stretch(child) && cross.0 == cross.1 {
                cross
            } else {
                (0, cross.1)
            }
        };

        // Natural sizes, then growing or shrinking to the space.
        let mut sizes: Vec<(i32, bool)> = Vec::with_capacity(children.len());
        let mut shares = 0i64;
        // Growing children keep their smallest size when others need more.
        let mut kept = 0;
        for child in children.iter_mut() {
            let grows = bounded && child.props.grow > 0;
            if grows {
                shares += child.props.grow as i64;
                kept += cx.px(match axis {
                    Axis::Horizontal => child.props.min.0,
                    Axis::Vertical => child.props.min.1,
                });
            }
            let size = if grows {
                0
            } else {
                let limits = axis.limits((0, space), across(child));
                axis.main(cx.measure(child, limits))
            };
            let shrinks = child.props.shrink.unwrap_or_else(|| child.widget.shrinks());
            sizes.push((size, shrinks && !grows));
        }
        let used: i64 = sizes.iter().map(|s| s.0 as i64).sum();
        let room = (space - kept).max(0);
        if bounded && used > room as i64 {
            level(&mut sizes, room);
        }
        let used: i64 = sizes.iter().map(|s| s.0 as i64).sum();
        let mut rest = (space as i64 - used).max(0);
        if shares > 0 {
            // Shares are taken one after the other from what is left, so
            // that rounding never loses a pixel.
            let mut open: Vec<usize> = (0..children.len())
                .filter(|&i| children[i].props.grow > 0)
                .collect();
            // Children that need more than their share get it first.
            loop {
                let (total, free) = (shares.max(1), rest);
                let short = open.iter().position(|&i| {
                    let props = &children[i].props;
                    let min = cx.px(match axis {
                        Axis::Horizontal => props.min.0,
                        Axis::Vertical => props.min.1,
                    });
                    (min as i64) * total > free * props.grow as i64
                });
                let Some(at) = short else { break };
                let i = open.remove(at);
                let props = &children[i].props;
                let min = cx.px(match axis {
                    Axis::Horizontal => props.min.0,
                    Axis::Vertical => props.min.1,
                });
                sizes[i].0 = min;
                rest = (rest - min as i64).max(0);
                shares -= props.grow as i64;
            }
            for i in open {
                let share = children[i].props.grow as i64;
                let size = rest * share / shares.max(1);
                sizes[i].0 = size as i32;
                rest -= size;
                shares -= share;
            }
        }

        // Thickness: the largest child for its final length.
        let mut thickness = 0;
        let (mut above, mut below) = (0, 0);
        for (child, (size, _)) in children.iter_mut().zip(&sizes) {
            let limits = axis.limits((*size, *size), across(child));
            let measured = cx.measure(child, limits);
            thickness = thickness.max(axis.cross(measured));
            if axis == Axis::Horizontal {
                let baseline = child.baseline.unwrap_or(measured.h);
                above = above.max(baseline);
                below = below.max(measured.h - baseline);
            }
        }
        let baselines = axis == Axis::Horizontal
            && children
                .iter()
                .any(|c| c.props.align.unwrap_or(self.align) == Align::Baseline);
        if baselines {
            thickness = thickness.max(above + below);
        }
        let thickness = thickness.min(cross.1).max(cross.0);
        let content: i32 = sizes.iter().map(|s| s.0).sum::<i32>() + gaps;
        let length = content.min(main.1).max(main.0);

        let free = (length - content).max(0);
        let count = children.len() as i32;
        let (mut at, extra) = match self.justify {
            Justify::Start => (0, 0),
            Justify::Center => (free / 2, 0),
            Justify::End => (free, 0),
            Justify::Between if count > 1 => (0, free),
            Justify::Between => (0, 0),
        };
        let mut baseline = None;
        for (i, (child, (size, _))) in children.iter_mut().zip(&sizes).enumerate() {
            let stretched = if stretch(child) {
                (thickness, thickness)
            } else {
                (0, thickness)
            };
            let limits = axis.limits((*size, *size), stretched);
            let placed = cx.place(child, limits, 0, 0);
            let free = thickness - axis.cross(placed);
            let offset = match child.props.align.unwrap_or(self.align) {
                Align::Start | Align::Stretch => 0,
                Align::Center => free / 2,
                Align::End => free,
                Align::Baseline if axis == Axis::Horizontal => {
                    (thickness - above - below) / 2 + above - child.baseline.unwrap_or(placed.h)
                }
                Align::Baseline => 0,
            };
            let (x, y) = match axis {
                Axis::Horizontal => (at, offset),
                Axis::Vertical => (offset, at),
            };
            cx.move_to(child, x, y);
            if baseline.is_none() {
                baseline = child.baseline.map(|b| b + y);
            }
            at += size + gap;
            if extra > 0 && i as i32 + 1 < count {
                let (i, gaps) = (i as i32, count - 1);
                at += extra * (i + 1) / gaps - extra * i / gaps;
            }
        }
        cx.set_baseline(baseline);
        let size = match axis {
            Axis::Horizontal => (length, thickness),
            Axis::Vertical => (thickness, length),
        };
        limits.fit(size.0, size.1)
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }
}

struct Space;

impl<M: 'static> Widget<M> for Space {
    type State = ();

    fn update(&self, _: &Self, _: &mut (), _: &mut crate::UpdateCx<'_>) -> bool {
        false
    }

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        _: &mut LayoutCx<'_>,
    ) -> Size {
        limits.fit(0, 0)
    }

    fn paint(&self, _: &(), _: &Children<M>, _: &mut PaintCx<'_>) {}
}

/// Takes the free space and pushes its neighbours apart.
pub fn spacer<M: 'static>() -> Element<M> {
    Element::new(Space).grow(1)
}

struct Line {
    vertical: bool,
}

impl<M: 'static> Widget<M> for Line {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let width = cx.theme().scale.hairline();
        if self.vertical {
            limits.fit(width, limits.full_height(0))
        } else {
            limits.fit(limits.full_width(0), width)
        }
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.fill(cx.area(), cx.color(Tone::Line));
    }

    fn shrinks(&self) -> bool {
        false
    }
}

/// Horizontal line between parts of a column.
pub fn divider<M: 'static>() -> Element<M> {
    Element::new(Line { vertical: false })
}

/// Vertical line between parts of a row.
pub fn vertical_divider<M: 'static>() -> Element<M> {
    Element::new(Line { vertical: true }).align(Align::Stretch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinking_takes_from_the_longest() {
        let run = |sizes: &[(i32, bool)], space| {
            let mut sizes = sizes.to_vec();
            level(&mut sizes, space);
            sizes.iter().map(|s| s.0).collect::<Vec<_>>()
        };
        let all = [(30, true), (100, true), (200, true)];
        assert_eq!(run(&all, 330), [30, 100, 200]);
        assert_eq!(run(&all, 230), [30, 100, 100]);
        assert_eq!(run(&all, 130), [30, 50, 50]);
        assert_eq!(run(&all, 60), [20, 20, 20]);
        assert_eq!(run(&[(80, false), (100, true)], 100), [80, 20]);
        assert_eq!(run(&[(80, false), (100, true)], 50), [80, 0]);
    }
}
