//! Children in columns with equal rows.

use crate::element::{Align, Children, Element, Length, Limits, Size, UNBOUNDED, Widget};
use crate::{LayoutCx, PaintCx, UpdateCx};
use alloc::vec;
use alloc::vec::Vec;

/// Width of a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Track {
    /// Logical pixels.
    Fixed(i32),
    /// The widest child.
    Auto,
    /// Share of what the others leave.
    Share(u16),
}

#[derive(Clone, PartialEq)]
enum Columns {
    Tracks(Vec<Track>),
    /// As many equal columns as fit with this width.
    Repeat(i32),
}

#[derive(Clone, PartialEq)]
struct GridLayout {
    columns: Columns,
    gap: (i32, i32),
    align: Align,
}

pub struct Grid<M> {
    layout: GridLayout,
    children: Vec<Element<M>>,
}

/// Children row by row in the given columns, for example label and control
/// of a form: `grid([Track::Auto, Track::Share(1)], […])`.
pub fn grid<M: 'static>(
    columns: impl Into<Vec<Track>>,
    children: impl IntoIterator<Item = Element<M>>,
) -> Grid<M> {
    Grid::new(Columns::Tracks(columns.into()), children)
}

/// Equal tiles, as many per line as fit when each is at least `width` wide.
pub fn tile_grid<M: 'static>(
    width: i32,
    children: impl IntoIterator<Item = Element<M>>,
) -> Grid<M> {
    Grid::new(Columns::Repeat(width), children)
}

impl<M: 'static> Grid<M> {
    fn new(columns: Columns, children: impl IntoIterator<Item = Element<M>>) -> Self {
        Self {
            layout: GridLayout {
                columns,
                gap: (0, 0),
                align: Align::Stretch,
            },
            children: children.into_iter().collect(),
        }
    }

    pub fn gap(mut self, gap: i32) -> Self {
        self.layout.gap = (gap, gap);
        self
    }

    /// Space between columns and between rows.
    pub fn gaps(mut self, columns: i32, rows: i32) -> Self {
        self.layout.gap = (columns, rows);
        self
    }

    /// Vertical position of the children in their row.
    pub fn align_items(mut self, align: Align) -> Self {
        self.layout.align = align;
        self
    }
}

impl<M: 'static> From<Grid<M>> for Element<M> {
    fn from(grid: Grid<M>) -> Self {
        Element::with_children(grid.layout, grid.children)
    }
}

impl GridLayout {
    fn widths<M: 'static>(
        &self,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Vec<i32> {
        let gap = cx.px(self.gap.0);
        let tracks = match &self.columns {
            Columns::Tracks(tracks) => tracks.clone(),
            Columns::Repeat(width) => {
                let step = cx.px(*width).max(1) + gap;
                let count = if limits.max_w < UNBOUNDED {
                    ((limits.max_w + gap) / step).max(1) as usize
                } else {
                    children.len().max(1)
                };
                vec![Track::Share(1); count]
            }
        };
        let count = tracks.len().max(1);
        let gaps = gap * (count as i32 - 1);
        let space = if limits.max_w < UNBOUNDED {
            (limits.max_w - gaps).max(0)
        } else {
            UNBOUNDED
        };
        let mut left = space;
        let mut widths = vec![0; count];
        let mut natural = |column: usize, left: i32, cx: &mut LayoutCx<'_>| {
            let cells = children.iter_mut().skip(column).step_by(count);
            cells.fold(0, |w, child| {
                w.max(cx.measure(child, Limits::up_to(left, UNBOUNDED)).w)
            })
        };
        for (i, track) in tracks.iter().enumerate() {
            widths[i] = match track {
                Track::Fixed(width) => cx.px(*width).min(left),
                Track::Auto => natural(i, left, cx),
                Track::Share(_) if space >= UNBOUNDED => natural(i, left, cx),
                Track::Share(_) => continue,
            };
            left -= widths[i];
        }
        let share = |t: &Track| match t {
            Track::Share(n) if space < UNBOUNDED => *n as i64,
            _ => 0,
        };
        let mut shares: i64 = tracks.iter().map(share).sum();
        for (width, track) in widths.iter_mut().zip(&tracks) {
            let own = share(track);
            if own > 0 {
                *width = (left as i64 * own / shares) as i32;
                left -= *width;
                shares -= own;
            }
        }
        widths
    }
}

impl<M: 'static> Widget<M> for GridLayout {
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
        let widths = self.widths(children, limits, cx);
        let (gap_x, gap_y) = (cx.px(self.gap.0), cx.px(self.gap.1));
        let mut y = 0;
        for row in children.chunks_mut(widths.len()) {
            let cell = |child: &crate::Node<M>, width: i32| match child.props.width {
                // Controls with an own width stay at the start of the cell.
                Length::Auto => (width, width),
                _ => (0, width),
            };
            let mut height = 0;
            let (mut above, mut below) = (0, 0);
            for (child, &width) in row.iter_mut().zip(&widths) {
                let (min_w, max_w) = cell(child, width);
                let limits = Limits {
                    min_w,
                    max_w,
                    min_h: 0,
                    max_h: UNBOUNDED,
                };
                let size = cx.measure(child, limits);
                height = height.max(size.h);
                if child.props.align.unwrap_or(self.align) == Align::Baseline {
                    let baseline = child.baseline.unwrap_or(size.h);
                    above = above.max(baseline);
                    below = below.max(size.h - baseline);
                }
            }
            height = height.max(above + below);
            let mut x = 0;
            for (child, &width) in row.iter_mut().zip(&widths) {
                let align = child.props.align.unwrap_or(self.align);
                let (min_w, max_w) = cell(child, width);
                let limits = Limits {
                    min_w,
                    max_w,
                    min_h: if align == Align::Stretch { height } else { 0 },
                    max_h: height,
                };
                let size = cx.place(child, limits, x, y);
                match align {
                    Align::Center => cx.move_to(child, x, y + (height - size.h) / 2),
                    Align::End => cx.move_to(child, x, y + height - size.h),
                    Align::Baseline => {
                        let baseline = child.baseline.unwrap_or(size.h);
                        cx.move_to(child, x, y + above - baseline);
                    }
                    _ => {}
                }
                x += width + gap_x;
            }
            y += height + gap_y;
        }
        let width = widths.iter().sum::<i32>() + gap_x * (widths.len() as i32 - 1);
        limits.fit(width, (y - gap_y).max(0))
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }
}
