//! Versions of an object with their branches, newest first.

use super::list::Selection;
use super::rows::{Row, Rows};
use crate::element::{Children, Element, ElementExt, Limits, Role, Size, Widget};
use crate::theme::{TextRole, Tone};
use crate::{LayoutCx, PaintCx};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use synordel_gfx::{Icon, Point, Stroke};

const LANE: i32 = 18;
const ROW: i32 = 48;

/// One version.
#[derive(Clone, Debug)]
pub struct TimelineEntry {
    id: u64,
    parents: Vec<u64>,
    lane: usize,
    title: String,
    detail: String,
    badge: Option<(String, Tone)>,
    icon: Option<&'static str>,
    current: bool,
}

impl TimelineEntry {
    pub fn new(id: u64, title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            id,
            parents: Vec::new(),
            lane: 0,
            title: title.into(),
            detail: detail.into(),
            badge: None,
            icon: None,
            current: false,
        }
    }

    /// Version this one continues; call again for a joined branch.
    pub fn parent(mut self, id: u64) -> Self {
        self.parents.push(id);
        self
    }

    /// Column of the branch, 0 for the main one.
    pub fn lane(self, lane: usize) -> Self {
        Self { lane, ..self }
    }

    /// Name of the branch or a state.
    pub fn badge(self, text: impl Into<String>, tone: Tone) -> Self {
        Self {
            badge: Some((text.into(), tone)),
            ..self
        }
    }

    /// Icon instead of the plain mark, for example `snapshot`.
    pub fn icon(self, name: &'static str) -> Self {
        Self {
            icon: Some(name),
            ..self
        }
    }

    /// The version that is shown now.
    pub fn current(self) -> Self {
        Self {
            current: true,
            ..self
        }
    }
}

pub struct Timeline<M> {
    entries: Vec<TimelineEntry>,
    label: String,
    selected: Option<u64>,
    on_select: Option<Rc<dyn Fn(u64) -> M>>,
    on_activate: Option<Rc<dyn Fn(u64) -> M>>,
}

/// Versions from new to old with lines to the ones they come from.
pub fn timeline<M>(entries: impl IntoIterator<Item = TimelineEntry>) -> Timeline<M> {
    Timeline {
        entries: entries.into_iter().collect(),
        label: String::new(),
        selected: None,
        on_select: None,
        on_activate: None,
    }
}

impl<M> Timeline<M> {
    pub fn label(self, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    pub fn selected(self, id: Option<u64>) -> Self {
        Self {
            selected: id,
            ..self
        }
    }

    pub fn on_select(self, message: impl Fn(u64) -> M + 'static) -> Self {
        Self {
            on_select: Some(Rc::new(message)),
            ..self
        }
    }

    /// Double click or Enter.
    pub fn on_activate(self, message: impl Fn(u64) -> M + 'static) -> Self {
        Self {
            on_activate: Some(Rc::new(message)),
            ..self
        }
    }
}

/// Lines between the middle of a row and the middle of the next one, as
/// pairs of lanes.
type Links = Vec<(usize, usize)>;

/// Lines below every row. The line to the first parent stays in the lane of
/// the version and turns at the end; a joined branch turns at the start.
/// Lines to versions that are not listed run down to the end.
fn links(entries: &[TimelineEntry]) -> Vec<Links> {
    let mut rows: Vec<Links> = alloc::vec![Vec::new(); entries.len()];
    for (at, entry) in entries.iter().enumerate() {
        for (number, parent) in entry.parents.iter().enumerate() {
            let found = entries[at + 1..].iter().position(|e| e.id == *parent);
            let end = found.map_or(entries.len(), |i| at + 1 + i);
            let target = found.map_or(entry.lane, |i| entries[at + 1 + i].lane);
            let turn = if number == 0 { end - 1 } else { at };
            for (row, links) in rows.iter_mut().enumerate().take(end).skip(at) {
                let link = match row.cmp(&turn) {
                    core::cmp::Ordering::Less => (entry.lane, entry.lane),
                    core::cmp::Ordering::Equal => (entry.lane, target),
                    core::cmp::Ordering::Greater => (target, target),
                };
                if !links.contains(&link) {
                    links.push(link);
                }
            }
        }
    }
    rows
}

impl<M: Clone + 'static> From<Timeline<M>> for Element<M> {
    fn from(timeline: Timeline<M>) -> Self {
        let links = links(&timeline.entries);
        let lanes = timeline
            .entries
            .iter()
            .map(|e| e.lane + 1)
            .max()
            .unwrap_or(1);
        let entries = Rc::new(timeline.entries);
        let of_rows = entries.clone();
        let mut rows = Rows::new(Role::Timeline, entries.len(), move |row: Row| {
            let entry = &of_rows[row.index];
            let graph = Graph {
                lanes,
                lane: entry.lane,
                above: row
                    .index
                    .checked_sub(1)
                    .map_or(Vec::new(), |i| links[i].clone()),
                below: links[row.index].clone(),
                icon: entry.icon,
                current: entry.current,
            };
            let badge = entry
                .badge
                .as_ref()
                .map(|(text, tone)| crate::badge(text.as_str()).tone(*tone).shrink(true));
            let role = if entry.current {
                TextRole::Strong
            } else {
                TextRole::Body
            };
            // The title says what the version is and has the whole width.
            let detail = crate::text(entry.detail.as_str()).secondary();
            // As high as a badge, so that all titles stand at the same height.
            let second = crate::row([detail.element().grow(1)])
                .push_some(badge)
                .gap(8)
                .height(20);
            crate::row([
                Element::new(graph).fill_height(),
                crate::column([crate::text(entry.title.as_str()).role(role).into(), second])
                    .element()
                    .grow(1),
            ])
            .gap(8)
            .padding_each(8, 0, 12, 0)
        });
        rows.label = timeline.label;
        rows.row_height = ROW;
        rows.selection = entries
            .iter()
            .position(|e| Some(e.id) == timeline.selected)
            .map_or_else(Selection::none, Selection::single);
        if let Some(on_select) = timeline.on_select {
            let entries = entries.clone();
            rows.on_select = Some(Rc::new(move |selection: Selection| {
                let index = selection.caret().unwrap_or(0).min(entries.len() - 1);
                on_select(entries[index].id)
            }));
        }
        if let Some(on_activate) = timeline.on_activate {
            let entries = entries.clone();
            rows.on_activate = Some(Rc::new(move |index| on_activate(entries[index].id)));
        }
        Element::new(rows)
    }
}

/// Lanes, lines and mark of one row.
struct Graph {
    lanes: usize,
    lane: usize,
    above: Links,
    below: Links,
    icon: Option<&'static str>,
    current: bool,
}

impl<M: 'static> Widget<M> for Graph {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let width = cx.px(LANE) * self.lanes as i32;
        limits.fit(width, limits.full_height(0))
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let height = area.h as f32;
        let lane = cx.px(LANE);
        let x = |index: usize| (lane * index as i32 + lane / 2) as f32;
        let stroke = cx.theme().scale.pxf(1.5).max(1.0);
        let middle = area.h as f32 / 2.0;
        cx.clipped(area, |cx| {
            // Each row draws its half of the lines to its neighbours, with a
            // gap around its own mark.
            let gap = cx.px(if self.icon.is_some() { 12 } else { 9 }) as f32;
            for (links, top) in [(&self.above, middle - height), (&self.below, middle)] {
                for &(a, b) in links {
                    let below = top == middle;
                    let start = if below && a == self.lane { gap } else { 0.0 };
                    let end = if !below && b == self.lane { gap } else { 0.0 };
                    let (a_x, b_x) = (x(a), x(b));
                    let half = (b_x - a_x).abs() / 2.0;
                    let turn = top + height / 2.0;
                    let points = [
                        (a_x, top + start),
                        (a_x, turn - half),
                        (b_x, turn + half),
                        (b_x, top + height - end),
                    ];
                    let tone = if a.max(b) == 0 {
                        Tone::TextDisabled
                    } else {
                        Tone::Accent
                    };
                    let mut path = synordel_gfx::Path::new();
                    path.move_to(points[0].0, points[0].1);
                    for p in &points[1..] {
                        path.line_to(p.0, p.1);
                    }
                    cx.path(&path, Some(Stroke::new(stroke)), cx.color(tone));
                }
            }
        });
        let center = Point::new(x(self.lane), middle);
        if let Some(icon) = self.icon.and_then(Icon::named) {
            let side = cx.px(16);
            let left = center.x as i32 - side / 2;
            let color = cx.color(if self.current {
                Tone::AccentText
            } else {
                Tone::TextSecondary
            });
            cx.icon(&icon, left, (area.h - side) / 2, side, color, color);
            return;
        }
        let radius = cx.px(6) as f32;
        if self.current {
            cx.diamond(center, radius, cx.color(Tone::Accent));
        } else {
            let tone = if self.lane == 0 {
                Tone::TextSecondary
            } else {
                Tone::Accent
            };
            cx.diamond_line(center, radius, stroke, cx.color(tone));
        }
    }

    fn shrinks(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_leave_and_join() {
        let entry = |id: u64, lane, parents: &[u64]| {
            let entry = TimelineEntry::new(id, "", "").lane(lane);
            parents.iter().fold(entry, |e, p| e.parent(*p))
        };
        // 6 joins the branch 5 – 3, which left at 2.
        let list = [
            entry(6, 0, &[4, 5]),
            entry(5, 1, &[3]),
            entry(4, 0, &[2]),
            entry(3, 1, &[2]),
            entry(2, 0, &[1]),
        ];
        let mut links = links(&list);
        links.iter_mut().for_each(|row| row.sort_unstable());
        assert_eq!(
            links,
            [
                alloc::vec![(0, 0), (0, 1)],
                alloc::vec![(0, 0), (1, 1)],
                alloc::vec![(0, 0), (1, 1)],
                alloc::vec![(0, 0), (1, 0)],
                // The parent is not listed: the line goes on.
                alloc::vec![(0, 0)],
            ]
        );
    }
}
