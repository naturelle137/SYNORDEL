//! Tables: rows with columns that can be sorted and resized.

use super::list::Selection;
use super::rows::{Row, Rows};
use crate::context::PointerAction;
use crate::element::{Children, Element, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button, Cursor, Key};
use crate::theme::{TextRole, Tone};
use crate::{Event, EventCx, LayoutCx, PaintCx};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use synordel_gfx::text::{Align, LayoutOptions};
use synordel_gfx::{Chamfer, Icon, Rect};

/// Smallest width a column can be dragged to.
const LEAST: i32 = 48;
const PADDING: i32 = 12;

/// Heading and width of a column.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    title: String,
    /// Fixed width, or 0 to share the rest.
    width: i32,
    right: bool,
    sortable: bool,
}

impl Column {
    /// Column that shares the space the others leave.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            width: 0,
            right: false,
            sortable: false,
        }
    }

    pub fn width(self, width: i32) -> Self {
        Self { width, ..self }
    }

    /// For numbers: right-aligned.
    pub fn right(self) -> Self {
        Self {
            right: true,
            ..self
        }
    }

    pub fn sortable(self) -> Self {
        Self {
            sortable: true,
            ..self
        }
    }
}

/// Left edges and widths of the columns in device pixels.
type Places = Rc<Vec<(i32, i32)>>;

/// Widths set by dragging, shared by heading and rows.
#[derive(Default)]
struct Widths {
    set: Vec<Option<i32>>,
    places: Places,
}

pub struct Table<M> {
    rows: Rows<M>,
    columns: Rc<Vec<Column>>,
    sort: Option<(usize, bool)>,
    on_sort: Option<Rc<dyn Fn(usize, bool) -> M>>,
    widths: Rc<RefCell<Widths>>,
}

/// Table with `count` rows; `cell` describes one cell and is called only for
/// visible rows. Cells of `.right()` columns are aligned by the table.
pub fn table<M: Clone + 'static, E: Into<Element<M>>>(
    columns: impl Into<Vec<Column>>,
    count: usize,
    cell: impl Fn(Row, usize) -> E + 'static,
) -> Table<M> {
    let columns = Rc::new(columns.into());
    let widths = Rc::new(RefCell::new(Widths::default()));
    let (of_rows, headings) = (widths.clone(), columns.clone());
    let build = move |row: Row| {
        let cells = (0..headings.len()).map(|column| cell(row, column).into());
        let layout = Cells {
            columns: headings.clone(),
            widths: of_rows.clone(),
        };
        Element::with_children(layout, cells.collect())
    };
    let mut rows = Rows::new(Role::Table, count, build);
    rows.lines = true;
    Table {
        rows,
        columns,
        sort: None,
        on_sort: None,
        widths,
    }
}

impl<M: Clone + 'static> Table<M> {
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.rows.label = label.into();
        self
    }

    pub fn row_height(mut self, height: i32) -> Self {
        self.rows.row_height = height;
        self
    }

    /// Column the rows are sorted by, and whether ascending.
    pub fn sorted(mut self, column: usize, ascending: bool) -> Self {
        self.sort = Some((column, ascending));
        self
    }

    /// The user wants another order: column, and whether ascending.
    pub fn on_sort(mut self, message: impl Fn(usize, bool) -> M + 'static) -> Self {
        self.on_sort = Some(Rc::new(message));
        self
    }

    pub fn selection(mut self, selection: &Selection) -> Self {
        self.rows.selection = selection.clone();
        self
    }

    pub fn multiple(mut self) -> Self {
        self.rows.multiple = true;
        self
    }

    pub fn on_select(mut self, message: impl Fn(Selection) -> M + 'static) -> Self {
        self.rows.on_select = Some(Rc::new(message));
        self
    }

    pub fn on_activate(mut self, message: impl Fn(usize) -> M + 'static) -> Self {
        self.rows.on_activate = Some(Rc::new(message));
        self
    }

    pub fn names(mut self, name: impl Fn(usize) -> String + 'static) -> Self {
        self.rows.names = Some(Rc::new(name));
        self
    }
}

impl<M: Clone + 'static> From<Table<M>> for Element<M> {
    fn from(table: Table<M>) -> Self {
        let mut rows = table.rows;
        let (columns, widths) = (table.columns, table.widths);
        let (sort, on_sort) = (table.sort, table.on_sort);
        rows.header_height = crate::theme::size::ROW;
        rows.header = Some(alloc::boxed::Box::new(move |_, _| {
            Element::new(Heading {
                columns: columns.clone(),
                widths: widths.clone(),
                sort,
                on_sort: on_sort.clone(),
            })
        }));
        Element::new(rows)
    }
}

/// Edges of the columns within `width`; `set` holds dragged widths.
fn place(columns: &[Column], set: &[Option<i32>], width: i32, px: impl Fn(i32) -> i32) -> Places {
    let fixed = |i: usize| match set.get(i).copied().flatten() {
        Some(width) => Some(px(width)),
        None if columns[i].width > 0 => Some(px(columns[i].width)),
        None => None,
    };
    let used: i32 = (0..columns.len()).filter_map(fixed).sum();
    let sharing = (0..columns.len()).filter(|&i| fixed(i).is_none()).count() as i32;
    let least = px(LEAST * 2);
    let rest = (width - used).max(least * sharing);
    let (mut x, mut left, mut open) = (0, rest, sharing);
    let place = |i| {
        let width = fixed(i).unwrap_or_else(|| {
            let share = left / open;
            left -= share;
            open -= 1;
            share
        });
        x += width;
        (x - width, width)
    };
    Rc::new((0..columns.len()).map(place).collect())
}

/// One row: places the cells below their headings, which are laid out first.
struct Cells {
    columns: Rc<Vec<Column>>,
    widths: Rc<RefCell<Widths>>,
}

impl<M: 'static> Widget<M> for Cells {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let padding = cx.px(PADDING);
        let height = limits.full_height(0);
        let places = self.widths.borrow().places.clone();
        let columns = self.columns.iter().zip(places.iter());
        for (child, (column, &(x, width))) in children.iter_mut().zip(columns) {
            let inner = (width - 2 * padding).max(0);
            let size = cx.place(child, Limits::up_to(inner, height), 0, 0);
            let free = if column.right { inner - size.w } else { 0 };
            cx.move_to(child, x + padding + free, (height - size.h) / 2);
        }
        limits.fit(limits.full_width(0), height)
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }
}

struct Heading<M> {
    columns: Rc<Vec<Column>>,
    widths: Rc<RefCell<Widths>>,
    sort: Option<(usize, bool)>,
    on_sort: Option<Rc<dyn Fn(usize, bool) -> M>>,
}

#[derive(Default)]
struct HeadingState {
    /// Dragged widths survive new views here.
    set: Vec<Option<i32>>,
    hovered: Option<usize>,
    pressed: Option<usize>,
    /// Column being resized and the distance of the pointer to its edge.
    resizing: Option<(usize, i32)>,
    current: usize,
}

impl<M: 'static> Heading<M> {
    fn places(&self) -> Places {
        self.widths.borrow().places.clone()
    }

    /// Edge near `x` that can be dragged.
    fn edge_at(&self, x: i32, reach: i32) -> Option<usize> {
        let places = self.places();
        let last = places.len().saturating_sub(1);
        places[..last]
            .iter()
            .position(|(left, width)| (left + width - x).abs() <= reach)
    }

    fn column_at(&self, x: i32) -> Option<usize> {
        let places = self.places();
        places
            .iter()
            .position(|(left, w)| x >= *left && x < left + w)
    }

    fn sort_by(&self, column: usize, cx: &mut EventCx<'_, M>) {
        if let Some(on_sort) = &self.on_sort
            && self.columns.get(column).is_some_and(|c| c.sortable)
        {
            let ascending = !matches!(self.sort, Some((c, true)) if c == column);
            cx.emit(on_sort(column, ascending));
        }
    }

    fn is_sortable(&self) -> bool {
        self.on_sort.is_some() && self.columns.iter().any(|c| c.sortable)
    }
}

impl<M: 'static> Widget<M> for Heading<M> {
    type State = HeadingState;

    fn layout(
        &self,
        state: &mut HeadingState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let size = limits.fit(limits.full_width(0), 0);
        let places = place(&self.columns, &state.set, size.w, |v| cx.px(v));
        let mut widths = self.widths.borrow_mut();
        widths.set.clone_from(&state.set);
        widths.places = places;
        size
    }

    fn paint(&self, state: &HeadingState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let line = cx.theme().scale.hairline();
        cx.fill(area, cx.color(Tone::Surface));
        let (padding, side) = (cx.px(PADDING), cx.px(12));
        for (i, (column, &(x, width))) in self.columns.iter().zip(self.places().iter()).enumerate()
        {
            let sorted = self.sort.filter(|s| s.0 == i);
            let hovered = state.hovered == Some(i) && column.sortable;
            let cell = Rect::new(x, 0, width, area.h);
            if hovered {
                cx.fill(cell, cx.color(Tone::Hover).with_alpha(150));
            }
            let arrow = if sorted.is_some() { side + cx.px(4) } else { 0 };
            let room = (width - 2 * padding - arrow).max(0);
            let style = cx.style(TextRole::SmallLabel);
            let layout = cx.text(&column.title, &style, &LayoutOptions::label(room as f32));
            let start = if column.right {
                x + padding + room - layout.width()
            } else {
                x + padding
            };
            let tone = if sorted.is_some() || hovered {
                Tone::Text
            } else {
                Tone::TextSecondary
            };
            let label = Rect::new(start, 0, layout.width(), area.h);
            cx.label(
                &column.title,
                TextRole::SmallLabel,
                tone,
                label,
                Align::Start,
            );
            if let Some((_, ascending)) = sorted
                && let Some(icon) = Icon::named(if ascending {
                    "chevron-up"
                } else {
                    "chevron-down"
                })
            {
                let color = cx.color(Tone::AccentText);
                let x = start + layout.width() + cx.px(4);
                cx.icon(&icon, x, (area.h - side) / 2, side, color, color);
            }
            if i + 1 < self.columns.len() {
                let inset = cx.px(8);
                let edge = Rect::new(x + width - line, inset, line, area.h - 2 * inset);
                let active = state.resizing.is_some_and(|(c, _)| c == i);
                let tone = if active { Tone::Accent } else { Tone::Line };
                cx.fill(edge, cx.color(tone));
            }
            if cx.is_focus_visible() && state.current == i {
                cx.focus_inside(cell, Chamfer::NONE);
            }
        }
        let bottom = Rect::new(0, area.h - line, area.w, line);
        cx.fill(bottom, cx.color(Tone::LineStrong));
    }

    fn event(
        &self,
        state: &mut HeadingState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let reach = cx.px(4);
        match event {
            Event::Hover(false) => {
                state.hovered = None;
                cx.repaint();
            }
            Event::Pointer(p) => match p.action {
                PointerAction::Move => {
                    if let Some((column, grab)) = state.resizing {
                        let left = self.places()[column].0;
                        let width = cx.theme().scale.logical(p.x - grab - left).max(LEAST);
                        state.set.resize(self.columns.len(), None);
                        state.set[column] = Some(width);
                        cx.set_cursor(Cursor::ResizeHorizontal);
                        return cx.relayout();
                    }
                    let edge = self.edge_at(p.x, reach);
                    if edge.is_some() {
                        cx.set_cursor(Cursor::ResizeHorizontal);
                    }
                    let over = self.column_at(p.x).filter(|_| edge.is_none());
                    if over != state.hovered {
                        state.hovered = over;
                        cx.repaint();
                    }
                }
                PointerAction::Down(Button::Left, clicks) => {
                    if let Some(edge) = self.edge_at(p.x, reach) {
                        if clicks == 2 {
                            // Back to the width of the application.
                            state.set.resize(self.columns.len(), None);
                            state.set[edge] = None;
                            cx.relayout();
                        } else {
                            let (left, width) = self.places()[edge];
                            state.resizing = Some((edge, p.x - left - width));
                        }
                    } else {
                        state.pressed = self.column_at(p.x);
                    }
                    cx.handled();
                }
                PointerAction::Up(_) => {
                    state.resizing = None;
                    let released = self.column_at(p.x).filter(|_| cx.contains(p.x, p.y));
                    if let Some(column) = state.pressed.take()
                        && released == Some(column)
                    {
                        state.current = column;
                        self.sort_by(column, cx);
                    }
                    cx.repaint();
                }
                _ => {}
            },
            Event::Key(key) => {
                match key.key() {
                    Key::Left => state.current = state.current.saturating_sub(1),
                    Key::Right => {
                        state.current =
                            (state.current + 1).min(self.columns.len().saturating_sub(1));
                    }
                    Key::Enter | Key::Space if key.repeat => {}
                    Key::Enter | Key::Space => self.sort_by(state.current, cx),
                    _ => return,
                }
                cx.handled();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &HeadingState) -> Focus {
        if self.is_sortable() {
            Focus::Own
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &HeadingState) -> Option<Semantics> {
        let titles: Vec<&str> = self.columns.iter().map(|c| c.title.as_str()).collect();
        Some(Semantics::new(Role::Other, titles.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fill_the_width() {
        let columns = [
            Column::new("a"),
            Column::new("b").width(100),
            Column::new("c"),
        ];
        let same = |v| v;
        assert_eq!(
            *place(&columns, &[], 501, same),
            [(0, 200), (200, 100), (300, 201)]
        );
        let set = [Some(50), None, None];
        assert_eq!(
            *place(&columns, &set, 500, same),
            [(0, 50), (50, 100), (150, 350)]
        );
        // Too narrow: columns keep a readable width.
        assert_eq!(
            *place(&columns, &[], 100, same),
            [(0, 96), (96, 100), (196, 96)]
        );
    }
}
