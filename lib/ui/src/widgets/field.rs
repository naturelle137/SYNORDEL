//! Object field: things placed freely on a plane, with lines between them.

use crate::context::PointerAction;
use crate::element::{Children, Element, ElementExt, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button, Cursor, Key, KeyEvent};
use crate::theme::{TextRole, Tone, size};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::collections::BinaryHeap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Reverse;
use synordel_gfx::text::LayoutOptions;
use synordel_gfx::{Chamfer, Color, Point, Rect};

/// Positions snap to this grid, logical pixels.
const GRID: i32 = 8;
/// Distance of the points of the raster.
const RASTER: i32 = 24;
/// Movement after which a click becomes dragging.
const SLACK: i32 = 4;

/// How far into a tile its edges and corners can be taken hold of, logical.
const HANDLE: i32 = 6;
const CORNER: i32 = 12;

/// One thing in a [`field`].
pub struct Tile<M> {
    id: u64,
    x: i32,
    y: i32,
    size: (i32, i32),
    label: String,
    content: Element<M>,
}

impl<M: Clone + 'static> Tile<M> {
    /// Object with type icon, name and a secondary line. `x` and `y` are the
    /// logical position of its corner in the field.
    pub fn new(
        id: u64,
        (x, y): (i32, i32),
        icon: &str,
        name: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        let (name, detail) = (name.into(), detail.into());
        let detail = (!detail.is_empty()).then(|| crate::text(detail).secondary());
        let content = crate::row([
            crate::icon(icon).size(24).two_tone().into(),
            crate::column([crate::text(name.as_str()).role(TextRole::Label).into()])
                .push_some(detail)
                .element()
                .grow(1),
        ])
        .gap(12)
        .padding_xy(12, 0);
        Self {
            id,
            x,
            y,
            size: (200, 56),
            label: name,
            content,
        }
    }

    /// Any other content; `label` names it for assistive technology.
    pub fn custom(
        id: u64,
        (x, y): (i32, i32),
        size: (i32, i32),
        label: impl Into<String>,
        content: impl Into<Element<M>>,
    ) -> Self {
        Self {
            id,
            x,
            y,
            size,
            label: label.into(),
            content: content.into(),
        }
    }

    pub fn size(self, width: i32, height: i32) -> Self {
        Self {
            size: (width, height),
            ..self
        }
    }
}

/// Relation between two tiles.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    from: u64,
    to: u64,
    label: String,
    tone: Tone,
}

impl Edge {
    /// Line that ends with a mark at `to`.
    pub fn new(from: u64, to: u64) -> Self {
        Self {
            from,
            to,
            label: String::new(),
            tone: Tone::TextDisabled,
        }
    }

    /// Kind of the relation, on the line.
    pub fn label(self, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    pub fn tone(self, tone: Tone) -> Self {
        Self { tone, ..self }
    }
}

struct Place {
    id: u64,
    x: i32,
    y: i32,
    size: (i32, i32),
    label: String,
}

#[allow(clippy::type_complexity)]
struct Plane<M> {
    places: Vec<Place>,
    edges: Vec<Edge>,
    selected: Vec<u64>,
    raster: bool,
    /// Colour below the field, for the names of relations on their lines.
    ground: Tone,
    label: String,
    on_select: Option<Box<dyn Fn(Vec<u64>) -> M>>,
    on_move: Option<Box<dyn Fn(Vec<(u64, i32, i32)>) -> M>>,
    on_activate: Option<Box<dyn Fn(u64) -> M>>,
    on_resize: Option<Box<dyn Fn(Vec<Bounds>) -> M>>,
    on_view: Option<Box<dyn Fn((i32, i32)) -> M>>,
    /// Smallest and largest size of a tile that is resized.
    sizes: ((i32, i32), (i32, i32)),
}

/// Identity, corner and size of a tile, logical pixels.
pub type Bounds = (u64, i32, i32, i32, i32);

/// Which edges are dragged: -1 the left or upper one, 1 the right or lower.
type Edges = (i32, i32);

pub struct Field<M> {
    plane: Plane<M>,
    contents: Vec<Element<M>>,
}

/// Plane with freely placed tiles. The application keeps the positions.
/// Click and frame select, dragging moves the selected tiles, double click or
/// Enter opens; the arrow keys go to the next tile and with Ctrl move it.
pub fn field<M: Clone + 'static>(tiles: impl IntoIterator<Item = Tile<M>>) -> Field<M> {
    let mut places = Vec::new();
    let mut contents = Vec::new();
    for tile in tiles {
        contents.push(tile.content.key(tile.id));
        places.push(Place {
            id: tile.id,
            x: tile.x,
            y: tile.y,
            size: tile.size,
            label: tile.label,
        });
    }
    Field {
        plane: Plane {
            places,
            edges: Vec::new(),
            selected: Vec::new(),
            raster: true,
            ground: Tone::Surface,
            label: String::new(),
            on_select: None,
            on_move: None,
            on_activate: None,
            on_resize: None,
            on_view: None,
            sizes: ((1, 1), (i32::MAX, i32::MAX)),
        },
        contents,
    }
}

impl<M> Field<M> {
    pub fn edges(mut self, edges: impl IntoIterator<Item = Edge>) -> Self {
        self.plane.edges = edges.into_iter().collect();
        self
    }

    pub fn selected(mut self, ids: &[u64]) -> Self {
        self.plane.selected = ids.to_vec();
        self
    }

    /// Points in the background.
    pub fn raster(mut self, raster: bool) -> Self {
        self.plane.raster = raster;
        self
    }

    /// Colour the field lies on, if it is not that of a window.
    pub fn ground(mut self, tone: Tone) -> Self {
        self.plane.ground = tone;
        self
    }

    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.plane.label = label.into();
        self
    }

    pub fn on_select(mut self, message: impl Fn(Vec<u64>) -> M + 'static) -> Self {
        self.plane.on_select = Some(Box::new(message));
        self
    }

    /// New positions of all moved tiles, on the grid.
    pub fn on_move(mut self, message: impl Fn(Vec<(u64, i32, i32)>) -> M + 'static) -> Self {
        self.plane.on_move = Some(Box::new(message));
        self
    }

    pub fn on_activate(mut self, message: impl Fn(u64) -> M + 'static) -> Self {
        self.plane.on_activate = Some(Box::new(message));
        self
    }

    /// Lets tiles be resized at their edges and corners, and with Ctrl+Shift
    /// and the arrow keys, between these sizes on the grid. The message has
    /// the new bounds of all resized tiles.
    pub fn on_resize(
        mut self,
        smallest: (i32, i32),
        largest: (i32, i32),
        message: impl Fn(Vec<Bounds>) -> M + 'static,
    ) -> Self {
        self.plane.sizes = (smallest, largest);
        self.plane.on_resize = Some(Box::new(message));
        self
    }

    /// How far the plane has been moved, logical pixels: a tile at `(x, y)`
    /// is shown at `(x, y)` plus this.
    pub fn on_view(mut self, message: impl Fn((i32, i32)) -> M + 'static) -> Self {
        self.plane.on_view = Some(Box::new(message));
        self
    }
}

impl<M: Clone + 'static> From<Field<M>> for Element<M> {
    fn from(field: Field<M>) -> Self {
        Element::with_children(field.plane, field.contents)
    }
}

#[derive(Default)]
pub struct FieldState {
    /// Device pixels the plane is moved.
    pan: (i32, i32),
    action: Action,
    pointer: (i32, i32),
    hovered: Option<u64>,
    /// Tile the keyboard is on.
    current: Option<u64>,
    /// Of the last layout.
    scale: synordel_gfx::Scale,
    /// The pan the application was told last, logical.
    told: (i32, i32),
    /// Size of the last layout.
    view: Size,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Action {
    #[default]
    None,
    /// Pressed on a tile at a point; `only` = a click selects just this one.
    Pressed { x: i32, y: i32, only: Option<u64> },
    /// Moving the selected tiles since a point.
    Moving { x: i32, y: i32 },
    /// Dragging edges of one tile since a point.
    Resizing {
        id: u64,
        edges: Edges,
        x: i32,
        y: i32,
    },
    /// Drawing a frame from a point.
    Framing { x: i32, y: i32 },
    /// Moving the plane.
    Panning { x: i32, y: i32 },
}

/// Line of horizontal, vertical and 45° pieces. It leaves `a` and reaches `b`
/// along one axis, with a straight piece of `stub` pixels at both ends if
/// there is room.
fn route(a: (i32, i32), b: (i32, i32), horizontal: bool, stub: i32) -> Vec<(f32, f32)> {
    // Written for the horizontal case; the other one exchanges the axes.
    let turn = |p: (i32, i32)| if horizontal { p } else { (p.1, p.0) };
    let (a, b) = (turn(a), turn(b));
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (x, y) = (dx.signum(), dy.signum());
    let (along, aside) = (dx.abs(), dy.abs());
    let stub = stub.min(along / 2);
    let mut points = Vec::with_capacity(6);
    points.push(a);
    if along - 2 * stub >= aside {
        let straight = (along - aside) / 2;
        points.push((a.0 + x * straight, a.1));
        points.push((a.0 + x * (straight + aside), b.1));
    } else {
        let first = along / 2 - stub;
        let second = along - 2 * stub - first;
        points.push((a.0 + x * stub, a.1));
        points.push((a.0 + x * (stub + first), a.1 + y * first));
        points.push((a.0 + x * (stub + first), b.1 - y * second));
        points.push((b.0 - x * stub, b.1));
    }
    points.push(b);
    points.dedup();
    let points = points.into_iter().map(turn);
    points.map(|(x, y)| (x as f32, y as f32)).collect()
}

/// Points on the borders of two boxes where a line between them starts and
/// ends: the sides that face each other, and whether these are the left and
/// right ones. Those are preferred if `enough` pixels are between them.
fn ends(a: Rect, b: Rect, enough: i32) -> ((i32, i32), (i32, i32), bool) {
    let center = |r: Rect| (r.x + r.w / 2, r.y + r.h / 2);
    let (from, to) = (center(a), center(b));
    let gap_x = (b.x - a.right()).max(a.x - b.right());
    let gap_y = (b.y - a.bottom()).max(a.y - b.bottom());
    if gap_x >= gap_y.min(enough) {
        if from.0 <= to.0 {
            ((a.right(), from.1), (b.x, to.1), true)
        } else {
            ((a.x, from.1), (b.right(), to.1), true)
        }
    } else if from.1 <= to.1 {
        ((from.0, a.bottom()), (to.0, b.y), false)
    } else {
        ((from.0, a.y), (to.0, b.bottom()), false)
    }
}

/// Where the label of a line stands.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Label {
    On(i32, i32),
    LeftOf(i32, i32),
    RightOf(i32, i32),
}

/// Where a name of this size stands: at its place if no tile and no other
/// name is there, else somewhere else along the line. `None` if there is no
/// free place.
fn name_plate(way: &Way, (w, h): (i32, i32), gap: i32, taken: &[Rect]) -> Option<Rect> {
    let wanted = match way.label {
        Label::On(x, y) => Rect::new(x - w / 2, y - h / 2, w, h),
        Label::RightOf(x, y) => Rect::new(x + gap, y - h / 2, w, h),
        Label::LeftOf(x, y) => Rect::new(x - gap - w, y - h / 2, w, h),
    };
    let free = |plate: &Rect| !taken.iter().any(|other| other.intersects(plate));
    if free(&wanted) {
        return Some(wanted);
    }
    let length = |pair: &&[(f32, f32)]| {
        ((pair[1].0 - pair[0].0).abs() + (pair[1].1 - pair[0].1).abs()) as i32
    };
    let mut pieces: Vec<&[(f32, f32)]> = way.points.windows(2).collect();
    pieces.sort_by_key(|pair| core::cmp::Reverse(length(pair)));
    let along = pieces.iter().flat_map(|pair| {
        [4, 2, 6, 1, 3, 5, 7].map(|eighth| {
            let at = |a: f32, b: f32| (a + (b - a) * eighth as f32 / 8.0) as i32;
            (at(pair[0].0, pair[1].0), at(pair[0].1, pair[1].1))
        })
    });
    // On the line, else beside it.
    let beside = |(x, y): (i32, i32)| {
        [
            (x - w / 2, y - h / 2),
            (x - w / 2, y - h - gap),
            (x - w / 2, y + gap),
            (x + gap, y - h / 2),
            (x - gap - w, y - h / 2),
        ]
    };
    let mut places = along.flat_map(beside).map(|(x, y)| Rect::new(x, y, w, h));
    places.find(free)
}

/// How a line runs from one tile to another.
#[derive(Clone, Debug, PartialEq)]
struct Way {
    points: Vec<(f32, f32)>,
    /// Middle of the mark at its end, in front of the tile.
    end: (i32, i32),
    label: Label,
}

/// Lengths for the lines, in device pixels.
#[derive(Clone, Copy)]
struct Measures {
    /// Half the size of the mark.
    mark: i32,
    stub: i32,
    /// Between a line and the tiles it goes around.
    margin: i32,
    corner: i32,
    /// See [`ends`].
    enough: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Above,
    Below,
}

/// The shortest way between two tiles, or one around the tiles in between: a
/// line through a third tile would say that it belongs to them.
fn way(a: Rect, b: Rect, others: &[Rect], m: Measures) -> Way {
    let (from, to, horizontal) = ends(a, b, m.enough);
    let end = match horizontal {
        true => (to.0 + m.mark * (from.0 - to.0).signum(), to.1),
        false => (to.0, to.1 + m.mark * (from.1 - to.1).signum()),
    };
    let direct = Way {
        points: route(from, end, horizontal, m.stub),
        end,
        label: Label::On((from.0 + end.0) / 2, (from.1 + end.1) / 2),
    };
    let is_free = |way: &Way| {
        let pairs = || way.points.windows(2);
        !others
            .iter()
            .any(|other| pairs().any(|pair| cuts(pair[0], pair[1], *other)))
    };
    if is_free(&direct) {
        return direct;
    }
    let sides = match horizontal {
        true => [Side::Below, Side::Above, Side::Right, Side::Left],
        false => [Side::Right, Side::Left, Side::Below, Side::Above],
    };
    let mut around = sides.iter().map(|side| around(a, b, others, *side, m));
    let found = around.find(is_free);
    found.or_else(|| routed(a, b, others, m)).unwrap_or(direct)
}

/// Points of the grid the search of [`routed`] looks at, at most.
const NODES: usize = 40_000;
/// What a turn costs compared with a pixel.
const TURN: u32 = 48;

/// The cheapest way in horizontal and vertical pieces that goes past every
/// tile, through the gaps between them, with its corners cut at 45°. `None`
/// if there is none.
fn routed(a: Rect, b: Rect, others: &[Rect], m: Measures) -> Option<Way> {
    let clear = m.margin / 2;
    let near = a.union(&b).inset(-12 * m.margin);
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    for r in others
        .iter()
        .filter(|r| r.intersects(&near))
        .chain([&a, &b])
    {
        xs.extend([r.x - clear, r.right() + clear]);
        ys.extend([r.y - clear, r.bottom() + clear]);
    }
    // Where a line leaves or reaches a side: from the tile to the grid.
    let sides = |r: Rect, gap: i32| {
        let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
        [
            ((r.right() + gap, y), (r.right() + clear, y)),
            ((r.x - gap, y), (r.x - clear, y)),
            ((x, r.bottom() + gap), (x, r.bottom() + clear)),
            ((x, r.y - gap), (x, r.y - clear)),
        ]
    };
    let (from, to) = (sides(a, 0), sides(b, m.mark));
    for (_, (x, y)) in from.iter().chain(&to) {
        xs.push(*x);
        ys.push(*y);
    }
    for axis in [&mut xs, &mut ys] {
        axis.sort_unstable();
        axis.dedup();
    }
    let (columns, rows) = (xs.len(), ys.len());
    if columns * rows > NODES {
        return None;
    }
    let walls: Vec<Rect> = others
        .iter()
        .chain([&a, &b])
        .map(|r| r.inset(1 - clear))
        .collect();
    let open = |p: (i32, i32), q: (i32, i32)| {
        !walls.iter().any(|r| {
            p.0.max(q.0) > r.x
                && p.0.min(q.0) < r.right()
                && p.1.max(q.1) > r.y
                && p.1.min(q.1) < r.bottom()
        })
    };
    let node = |p: (i32, i32)| {
        let column = xs.binary_search(&p.0).ok()?;
        Some((column, ys.binary_search(&p.1).ok()?))
    };
    // A state is a point and whether the line arrived there horizontally.
    let index = |column: usize, row: usize, flat: usize| 2 * (row * columns + column) + flat;
    let mut cost = alloc::vec![u32::MAX; 2 * columns * rows];
    let mut before = alloc::vec![usize::MAX; 2 * columns * rows];
    let mut next = BinaryHeap::new();
    for (side, (border, start)) in from.iter().enumerate() {
        if open(*start, *start) {
            let (column, row) = node(*start)?;
            let at = index(column, row, usize::from(side < 2));
            cost[at] = border.0.abs_diff(start.0) + border.1.abs_diff(start.1);
            next.push(Reverse((cost[at], at)));
        }
    }
    let goals: Vec<(usize, usize)> = to.iter().filter_map(|(_, p)| node(*p)).collect();
    let found = loop {
        let Reverse((so_far, at)) = next.pop()?;
        if so_far > cost[at] {
            continue;
        }
        let (column, row, flat) = ((at / 2) % columns, (at / 2) / columns, at % 2);
        let reached = goals.iter().position(|goal| *goal == (column, row));
        if let Some(side) = reached {
            break (at, to[side].0);
        }
        let steps = [
            (column.checked_sub(1), Some(row), 1),
            (Some(column + 1).filter(|c| *c < columns), Some(row), 1),
            (Some(column), row.checked_sub(1), 0),
            (Some(column), Some(row + 1).filter(|r| *r < rows), 0),
        ];
        for (c, r, heading) in steps {
            let (Some(c), Some(r)) = (c, r) else {
                continue;
            };
            let (p, q) = ((xs[column], ys[row]), (xs[c], ys[r]));
            if !open(p, q) {
                continue;
            }
            let turn = if heading == flat { 0 } else { TURN };
            let sum = so_far + p.0.abs_diff(q.0) + p.1.abs_diff(q.1) + turn;
            let reached = index(c, r, heading);
            if sum < cost[reached] {
                (cost[reached], before[reached]) = (sum, at);
                next.push(Reverse((sum, reached)));
            }
        }
    };
    let (mut at, end) = found;
    let mut path = alloc::vec![end];
    loop {
        path.push((xs[(at / 2) % columns], ys[(at / 2) / columns]));
        if before[at] == usize::MAX {
            break;
        }
        at = before[at];
    }
    // The side it left from.
    let first = path[path.len() - 1];
    path.push(from.iter().find(|(_, start)| *start == first)?.0);
    path.reverse();
    Some(cut_corners(path, end, m))
}

/// Keeps only the corners of a path and cuts them.
fn cut_corners(mut path: Vec<(i32, i32)>, end: (i32, i32), m: Measures) -> Way {
    path.dedup();
    let mut at = 1;
    while at + 1 < path.len() {
        let (p, q, r) = (path[at - 1], path[at], path[at + 1]);
        if (p.0 == q.0 && q.0 == r.0) || (p.1 == q.1 && q.1 == r.1) {
            path.remove(at);
        } else {
            at += 1;
        }
    }
    let length = |p: (i32, i32), q: (i32, i32)| (p.0 - q.0).abs() + (p.1 - q.1).abs();
    let longest = path.windows(2).max_by_key(|pair| length(pair[0], pair[1]));
    let label = longest.map_or(end, |pair| {
        ((pair[0].0 + pair[1].0) / 2, (pair[0].1 + pair[1].1) / 2)
    });
    let toward = |p: (i32, i32), q: (i32, i32), by: i32| {
        (
            p.0 + (q.0 - p.0).signum() * by,
            p.1 + (q.1 - p.1).signum() * by,
        )
    };
    let mut points = alloc::vec![path[0]];
    for corner in path.windows(3) {
        let (p, q, r) = (corner[0], corner[1], corner[2]);
        let cut = (m.margin / 2).min(length(p, q) / 2).min(length(q, r) / 2);
        points.extend([toward(q, p, cut), toward(q, r, cut)]);
    }
    points.push(path[path.len() - 1]);
    points.dedup();
    Way {
        points: points
            .into_iter()
            .map(|(x, y)| (x as f32, y as f32))
            .collect(),
        end,
        label: Label::On(label.0, label.1),
    }
}

/// Leaves `a` and reaches `b` on the same side, with corners cut at 45°.
fn around(a: Rect, b: Rect, others: &[Rect], side: Side, m: Measures) -> Way {
    // Written for the right side; the others mirror or exchange the axes.
    let turn = |r: Rect| match side {
        Side::Right => r,
        Side::Left => Rect::new(-r.right(), r.y, r.w, r.h),
        Side::Below => Rect::new(r.y, r.x, r.h, r.w),
        Side::Above => Rect::new(-r.bottom(), r.x, r.h, r.w),
    };
    let back = |(x, y): (i32, i32)| match side {
        Side::Right => (x, y),
        Side::Left => (-x, y),
        Side::Below => (y, x),
        Side::Above => (y, -x),
    };
    let (a, b) = (turn(a), turn(b));
    let (top, bottom) = (a.y + a.h / 2, b.y + b.h / 2);
    let (low, high) = (top.min(bottom), top.max(bottom));
    let mut x = a.right().max(b.right()) + m.margin;
    let mut beside: Vec<Rect> = others
        .iter()
        .map(|other| turn(*other))
        .filter(|other| other.y < high && other.bottom() > low)
        .collect();
    beside.sort_by_key(|other| other.x);
    for other in beside {
        if x > other.x - m.margin && x < other.right() + m.margin {
            x = other.right() + m.margin;
        }
    }
    let end = (b.right() + m.mark, bottom);
    let down = (bottom - top).signum();
    let corner = m.corner.min((high - low) / 2).min(x - end.0).max(0);
    let points = [
        (a.right(), top),
        (x - corner, top),
        (x, top + down * corner),
        (x, bottom - down * corner),
        (x - corner, bottom),
        end,
    ];
    let mut points: Vec<(i32, i32)> = points.into_iter().map(back).collect();
    points.dedup();
    let (x, y) = back((x, (top + bottom) / 2));
    Way {
        points: points
            .into_iter()
            .map(|(x, y)| (x as f32, y as f32))
            .collect(),
        end: back(end),
        label: match side {
            Side::Right => Label::RightOf(x, y),
            Side::Left => Label::LeftOf(x, y),
            Side::Above | Side::Below => Label::On(x, y),
        },
    }
}

/// Whether a line crosses a box.
fn cuts(p: (f32, f32), q: (f32, f32), r: Rect) -> bool {
    let (left, top) = (r.x as f32, r.y as f32);
    let (right, bottom) = (r.right() as f32, r.bottom() as f32);
    let beside = p.0.max(q.0) <= left
        || p.0.min(q.0) >= right
        || p.1.max(q.1) <= top
        || p.1.min(q.1) >= bottom;
    if beside {
        return false;
    }
    // Corners on both sides of the line.
    let side = |x: f32, y: f32| (q.0 - p.0) * (y - p.1) - (q.1 - p.1) * (x - p.0);
    let corners = [(left, top), (right, top), (left, bottom), (right, bottom)];
    let above = corners.iter().any(|&(x, y)| side(x, y) > 0.0);
    let below = corners.iter().any(|&(x, y)| side(x, y) < 0.0);
    above && below
}

fn frame(a: (i32, i32), b: (i32, i32)) -> Rect {
    Rect::from_edges(a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
}

impl<M: Clone + 'static> Plane<M> {
    fn is_selected(&self, id: u64) -> bool {
        self.selected.contains(&id)
    }

    /// Distance the selected tiles are dragged, in logical pixels on the
    /// grid.
    fn shift(&self, state: &FieldState, scale: synordel_gfx::Scale) -> (i32, i32) {
        let Action::Moving { x, y } = state.action else {
            return (0, 0);
        };
        Self::dragged(state, x, y, scale)
    }

    /// Distance the pointer has been dragged from a point, in logical pixels
    /// on the grid.
    fn dragged(state: &FieldState, x: i32, y: i32, scale: synordel_gfx::Scale) -> (i32, i32) {
        let snap = |v: i32| (scale.logical(v) + GRID / 2).div_euclid(GRID) * GRID;
        (snap(state.pointer.0 - x), snap(state.pointer.1 - y))
    }

    /// Bounds of a tile whose edges are moved by logical pixels.
    fn resized(&self, place: &Place, edges: Edges, (dx, dy): (i32, i32)) -> Bounds {
        let (smallest, largest) = self.sizes;
        let axis = |from: i32, length: i32, side: i32, by: i32, least: i32, most: i32| {
            if side == 0 {
                return (from, length);
            }
            // A tile that is outside of the limits keeps its size until it
            // is dragged towards them.
            let new = (length + side * by).clamp(least.min(length), most.max(length));
            (if side < 0 { from + length - new } else { from }, new)
        };
        let (w, h) = place.size;
        let (x, w) = axis(place.x, w, edges.0, dx, smallest.0, largest.0);
        let (y, h) = axis(place.y, h, edges.1, dy, smallest.1, largest.1);
        (place.id, x, y, w, h)
    }

    /// The edges of a tile at a point of the widget.
    fn edges_at(&self, rect: Rect, x: i32, y: i32, scale: synordel_gfx::Scale) -> Option<Edges> {
        self.on_resize.as_ref()?;
        let (near, corner) = (scale.px(HANDLE), scale.px(CORNER));
        let side = |at: i32, from: i32, to: i32, reach: i32| match () {
            () if at < from + reach => -1,
            () if at >= to - reach => 1,
            () => 0,
        };
        let edges = (
            side(x, rect.x, rect.right(), near),
            side(y, rect.y, rect.bottom(), near),
        );
        if edges == (0, 0) {
            return None;
        }
        // At a corner the other edge is meant, too.
        Some((
            side(x, rect.x, rect.right(), corner),
            side(y, rect.y, rect.bottom(), corner),
        ))
    }

    fn cursor(edges: Edges) -> Cursor {
        match edges {
            (_, 0) => Cursor::ResizeHorizontal,
            (0, _) => Cursor::ResizeVertical,
            (a, b) if a == b => Cursor::ResizeDiagonalDown,
            _ => Cursor::ResizeDiagonalUp,
        }
    }

    fn emit_resize(&self, bounds: Vec<Bounds>, cx: &mut EventCx<'_, M>) {
        let changed = |b: &Bounds| {
            let place = self.places.iter().find(|p| p.id == b.0);
            place.is_some_and(|p| (p.x, p.y, p.size.0, p.size.1) != (b.1, b.2, b.3, b.4))
        };
        let bounds: Vec<Bounds> = bounds.into_iter().filter(changed).collect();
        if let Some(on_resize) = self.on_resize.as_ref().filter(|_| !bounds.is_empty()) {
            cx.emit(on_resize(bounds));
        }
    }

    /// Box of a tile in the widget.
    fn rect(&self, place: &Place, state: &FieldState, scale: synordel_gfx::Scale) -> Rect {
        let (dx, dy) = if self.is_selected(place.id) {
            self.shift(state, scale)
        } else {
            (0, 0)
        };
        let mut logical = Rect::new(place.x + dx, place.y + dy, place.size.0, place.size.1);
        if let Action::Resizing { id, edges, x, y } = state.action
            && id == place.id
        {
            let by = Self::dragged(state, x, y, scale);
            let (_, x, y, w, h) = self.resized(place, edges, by);
            logical = Rect::new(x, y, w, h);
        }
        scale.rect(logical).translate(state.pan.0, state.pan.1)
    }

    fn tile_at(
        &self,
        state: &FieldState,
        scale: synordel_gfx::Scale,
        x: i32,
        y: i32,
    ) -> Option<u64> {
        let mut tiles = self.places.iter().rev();
        tiles
            .find(|p| self.rect(p, state, scale).contains(x, y))
            .map(|p| p.id)
    }

    fn select(&self, ids: Vec<u64>, cx: &mut EventCx<'_, M>) {
        if let Some(on_select) = self.on_select.as_ref().filter(|_| ids != self.selected) {
            cx.emit(on_select(ids));
        }
    }

    fn arrange(&self, state: &FieldState, children: &mut Children<M>, cx: &mut EventCx<'_, M>) {
        let scale = cx.theme().scale;
        for (child, place) in children.iter_mut().zip(&self.places) {
            let rect = self.rect(place, state, scale);
            cx.move_to(child, rect.x, rect.y);
        }
        cx.repaint();
    }

    /// Moves tiles by logical pixels.
    fn move_tiles(&self, ids: &[u64], dx: i32, dy: i32, cx: &mut EventCx<'_, M>) {
        if let Some(on_move) = &self.on_move {
            let tiles = self.places.iter().filter(|p| ids.contains(&p.id));
            let moved: Vec<_> = tiles.map(|p| (p.id, p.x + dx, p.y + dy)).collect();
            if !moved.is_empty() && (dx, dy) != (0, 0) {
                cx.emit(on_move(moved));
            }
        }
    }

    /// Nearest tile in a direction from the current one.
    fn neighbour(&self, from: u64, dx: i32, dy: i32) -> Option<u64> {
        let center = |p: &Place| (p.x + p.size.0 / 2, p.y + p.size.1 / 2);
        let start = center(self.places.iter().find(|p| p.id == from)?);
        let others = self.places.iter().filter(|p| p.id != from);
        let cost = |p: &Place| {
            let (x, y) = center(p);
            let (x, y) = (x - start.0, y - start.1);
            let (along, aside) = if dx != 0 {
                (x * dx, y.abs())
            } else {
                (y * dy, x.abs())
            };
            // Things beside the direction count as further away.
            (along > 0 && aside <= 2 * along).then_some(along + 2 * aside)
        };
        others
            .filter_map(|p| Some((cost(p)?, p.id)))
            .min()
            .map(|found| found.1)
    }

    fn key(
        &self,
        state: &mut FieldState,
        children: &mut Children<M>,
        key: &KeyEvent,
        cx: &mut EventCx<'_, M>,
    ) {
        if key.modifiers.alt || self.places.is_empty() {
            return;
        }
        let arrow = match key.key() {
            Key::Left => Some((-1, 0)),
            Key::Right => Some((1, 0)),
            Key::Up => Some((0, -1)),
            Key::Down => Some((0, 1)),
            _ => None,
        };
        let known = |id: &u64| self.places.iter().any(|p| p.id == *id);
        let current = state
            .current
            .filter(known)
            .or_else(|| self.selected.first().copied().filter(known));
        // The keys are with the plane again, not with something in a tile.
        if arrow.is_some() || key.key() == Key::Escape {
            cx.request_focus();
        }
        match (arrow, key.key()) {
            (_, Key::Space) if !key.modifiers.control => {
                let at = self.places.iter().position(|p| Some(p.id) == current);
                let child = at.and_then(|at| children.get(at));
                if !child.is_some_and(|child| cx.focus_within(child)) {
                    return;
                }
            }
            (Some((dx, dy)), _)
                if key.modifiers.control && key.modifiers.shift && self.on_resize.is_some() =>
            {
                let selected = self.places.iter().filter(|p| self.is_selected(p.id));
                let grown = |p| self.resized(p, (1, 1), (dx * GRID, dy * GRID));
                self.emit_resize(selected.map(grown).collect(), cx);
            }
            (Some((dx, dy)), _) if key.modifiers.control => {
                self.move_tiles(&self.selected, dx * GRID, dy * GRID, cx);
            }
            (Some((dx, dy)), _) => {
                let next = match current {
                    Some(id) => self.neighbour(id, dx, dy).unwrap_or(id),
                    None => self.places[0].id,
                };
                state.current = Some(next);
                self.select(alloc::vec![next], cx);
                self.show(state, next, children, cx);
            }
            (_, Key::Enter) => {
                if let (Some(id), Some(on_activate)) = (current, &self.on_activate)
                    && !key.repeat
                {
                    cx.emit(on_activate(id));
                }
            }
            (_, Key::Escape) if !self.selected.is_empty() => self.select(Vec::new(), cx),
            _ if key.modifiers.control && key.character() == Some('a') => {
                self.select(self.places.iter().map(|p| p.id).collect(), cx);
            }
            _ => return,
        }
        cx.handled();
    }

    /// Moves the plane so that a tile is visible.
    fn show(
        &self,
        state: &mut FieldState,
        id: u64,
        children: &mut Children<M>,
        cx: &mut EventCx<'_, M>,
    ) {
        let scale = cx.theme().scale;
        let Some(place) = self.places.iter().find(|p| p.id == id) else {
            return;
        };
        let rect = self.rect(place, state, scale).inset(-cx.px(16));
        let size = cx.size();
        let axis = |from: i32, to: i32, view: i32| {
            if from < 0 { -from } else { (view - to).min(0) }
        };
        state.pan.0 += axis(rect.x, rect.right(), size.w);
        state.pan.1 += axis(rect.y, rect.bottom(), size.h);
        self.arrange(state, children, cx);
    }

    /// Keeps a part of the tiles in reach.
    fn pan_by(&self, state: &mut FieldState, dx: i32, dy: i32, cx: &EventCx<'_, M>) -> bool {
        let before = state.pan;
        let wanted = (before.0 + dx, before.1 + dy);
        state.pan = self.in_reach(wanted, cx.size(), cx.theme().scale, cx.px(24));
        state.pan != before
    }

    /// The nearest pan that shows nothing but what there is.
    fn in_reach(
        &self,
        pan: (i32, i32),
        size: Size,
        scale: synordel_gfx::Scale,
        margin: i32,
    ) -> (i32, i32) {
        let origin = FieldState::default();
        let all = self.places.iter().fold(Rect::EMPTY, |all, p| {
            all.union(&self.rect(p, &origin, scale))
        });
        let axis = |pan: i32, from: i32, to: i32, view: i32| {
            // Free only as far as something is outside.
            let least = (view - margin - to).min(0);
            let most = (margin - from).max(0);
            pan.clamp(least, most)
        };
        (
            axis(pan.0, all.x, all.right(), size.w),
            axis(pan.1, all.y, all.bottom(), size.h),
        )
    }
}

impl<M: Clone + 'static> Widget<M> for Plane<M> {
    type State = FieldState;

    fn update(&self, _: &Self, state: &mut FieldState, _: &mut UpdateCx<'_>) -> bool {
        let exists = |id: &u64| self.places.iter().any(|p| p.id == *id);
        state.current = state.current.filter(exists);
        state.hovered = state.hovered.filter(exists);
        true
    }

    fn layout(
        &self,
        state: &mut FieldState,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let size = limits.fit(
            limits.full_width(cx.px(480)),
            limits.full_height(cx.px(320)),
        );
        let scale = cx.theme().scale;
        state.scale = scale;
        // A plane that has grown does not stay where a small one was moved.
        if size.w > state.view.w || size.h > state.view.h {
            state.pan = self.in_reach(state.pan, size, scale, cx.px(24));
        }
        state.view = size;
        for (child, place) in children.iter_mut().zip(&self.places) {
            let rect = self.rect(place, state, scale);
            cx.place(child, Limits::exactly(rect.w, rect.h), rect.x, rect.y);
        }
        size
    }

    fn paint(&self, state: &FieldState, children: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let scale = cx.theme().scale;
        let line = scale.hairline();
        if self.raster {
            let step = cx.px(RASTER);
            let from = (state.pan.0 + step / 2, state.pan.1 + step / 2);
            cx.dots(
                area,
                from,
                step,
                line,
                cx.color(Tone::LineStrong).with_alpha(150),
            );
        }
        let rect_of = |id: u64| {
            let place = self.places.iter().find(|p| p.id == id)?;
            Some(self.rect(place, state, scale))
        };
        let measures = Measures {
            mark: cx.px(4),
            stub: cx.px(12),
            margin: cx.px(14),
            corner: cx.px(10),
            enough: cx.px(48),
        };
        let mut labels = Vec::new();
        let touched = |id| self.is_selected(id) || state.hovered == Some(id);
        let is_active = |edge: &&Edge| touched(edge.from) || touched(edge.to);
        // Lines of the selected things are in front.
        let (front, back): (Vec<&Edge>, Vec<&Edge>) = self.edges.iter().partition(is_active);
        for edge in back.into_iter().chain(front) {
            let (Some(a), Some(b)) = (rect_of(edge.from), rect_of(edge.to)) else {
                continue;
            };
            let active = is_active(&edge);
            let tone = if active { Tone::Accent } else { edge.tone };
            let others = self.places.iter();
            let others = others.filter(|p| p.id != edge.from && p.id != edge.to);
            let others: Vec<Rect> = others.map(|p| self.rect(p, state, scale)).collect();
            let way = way(a, b, &others, measures);
            cx.polyline(&way.points, scale.pxf(1.5).max(1.0), cx.color(tone));
            let end = Point::new(way.end.0 as f32, way.end.1 as f32);
            cx.diamond(end, measures.mark as f32, cx.color(tone));
            if !edge.label.is_empty() {
                labels.push((edge.label.as_str(), way, active));
            }
        }
        let mut taken: Vec<Rect> = self
            .places
            .iter()
            .map(|p| self.rect(p, state, scale))
            .collect();
        // Those without a free place go above the tiles, to be read at all.
        let mut above = Vec::new();
        for (label, way, active) in labels {
            let style = cx.style(TextRole::Small);
            let layout = cx.text(label, &style, &LayoutOptions::label(cx.px(160) as f32));
            let size = (layout.width() + cx.px(8), layout.height());
            let tone = if active {
                Tone::AccentText
            } else {
                Tone::TextSecondary
            };
            match name_plate(&way, size, cx.px(4), &taken) {
                Some(plate) => {
                    taken.push(plate);
                    cx.fill(plate, cx.color(self.ground));
                    cx.draw_text(&layout, plate.x + cx.px(4), plate.y, cx.color(tone));
                }
                None => {
                    let (x, y) = match way.label {
                        Label::On(x, y) => (x - size.0 / 2, y),
                        Label::RightOf(x, y) => (x + cx.px(4), y),
                        Label::LeftOf(x, y) => (x - cx.px(4) - size.0, y),
                    };
                    let plate = Rect::new(x, y - size.1 / 2, size.0, size.1);
                    above.push((layout, plate, tone));
                }
            }
        }
        let cut = Chamfer::control(cx.px(size::CUT));
        // Moved tiles are in front of the others.
        for front in [false, true] {
            for (child, place) in children.iter().zip(&self.places) {
                let moving = match state.action {
                    Action::Moving { .. } => self.is_selected(place.id),
                    Action::Resizing { id, .. } => id == place.id,
                    _ => false,
                };
                if moving != front {
                    continue;
                }
                let rect = self.rect(place, state, scale);
                let selected = self.is_selected(place.id);
                let hovered = state.hovered == Some(place.id);
                let (fill, edge, width) = match (selected, hovered) {
                    (true, _) => (Tone::AccentPlane, Tone::Accent, line),
                    (_, true) => (Tone::Hover, Tone::LineStrong, line),
                    _ => (Tone::Raised, Tone::Line, line),
                };
                cx.shape(rect, cut, cx.color(fill), Some((cx.color(edge), width)));
                cx.child(child);
                if cx.is_focus_visible() && state.current == Some(place.id) {
                    let reach = cx.px(4);
                    let ring = Chamfer::control(cx.px(size::CUT) + reach * 3 / 5);
                    let color = (cx.color(Tone::Accent), cx.px(2));
                    cx.shape(rect.inset(-reach), ring, Color::TRANSPARENT, Some(color));
                }
            }
        }
        for (layout, plate, tone) in above {
            cx.fill(plate, cx.color(self.ground));
            cx.draw_text(&layout, plate.x + cx.px(4), plate.y, cx.color(tone));
        }
        if let Action::Framing { x, y } = state.action {
            let frame = frame((x, y), state.pointer);
            let accent = cx.color(Tone::Accent);
            cx.shape(
                frame,
                Chamfer::NONE,
                accent.with_alpha(36),
                Some((accent, line)),
            );
        }
        if cx.is_focus_visible() && state.current.is_none() {
            cx.focus_inside(area, Chamfer::NONE);
        }
    }

    fn event(
        &self,
        state: &mut FieldState,
        children: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let scale = cx.theme().scale;
        match event {
            Event::Hover(false) => {
                state.hovered = None;
                cx.repaint();
            }
            Event::Focus(true) => {
                if state.current.is_none() {
                    state.current = self.selected.first().copied();
                }
            }
            Event::Key(key) => self.key(state, children, key, cx),
            Event::Pointer(p) => {
                let before = core::mem::replace(&mut state.pointer, (p.x, p.y));
                let over = self.tile_at(state, scale, p.x, p.y);
                match p.action {
                    PointerAction::Move => {
                        if state.hovered != over && state.action == Action::None {
                            state.hovered = over;
                            cx.repaint();
                        }
                        if state.action == Action::None
                            && let Some(place) = self.places.iter().find(|p| Some(p.id) == over)
                        {
                            let rect = self.rect(place, state, scale);
                            if let Some(edges) = self.edges_at(rect, p.x, p.y, scale) {
                                cx.set_cursor(Self::cursor(edges));
                            }
                        }
                        match state.action {
                            Action::Resizing { edges, .. } => {
                                cx.set_cursor(Self::cursor(edges));
                                cx.relayout();
                            }
                            Action::Pressed { x, y, .. } => {
                                let far = (p.x - x).abs().max((p.y - y).abs()) > cx.px(SLACK);
                                if far && self.on_move.is_some() {
                                    state.action = Action::Moving { x, y };
                                    self.arrange(state, children, cx);
                                }
                            }
                            Action::Moving { .. } => {
                                cx.set_cursor(Cursor::Move);
                                self.arrange(state, children, cx);
                            }
                            Action::Framing { .. } => cx.repaint(),
                            Action::Panning { .. } => {
                                cx.set_cursor(Cursor::Move);
                                self.pan_by(state, p.x - before.0, p.y - before.1, cx);
                                self.arrange(state, children, cx);
                            }
                            Action::None => {}
                        }
                    }
                    PointerAction::Down(Button::Middle, _) => {
                        state.action = Action::Panning { x: p.x, y: p.y };
                        cx.handled();
                    }
                    PointerAction::Down(button @ (Button::Left | Button::Right), clicks) => {
                        let several = p.modifiers.control || p.modifiers.shift;
                        state.current = over;
                        // The press may be inside something in a tile.
                        cx.request_focus();
                        let mut only = None;
                        match over {
                            Some(id) if several && button == Button::Left => {
                                let mut ids = self.selected.clone();
                                match ids.iter().position(|i| *i == id) {
                                    Some(at) => _ = ids.remove(at),
                                    None => ids.push(id),
                                }
                                self.select(ids, cx);
                            }
                            Some(id) if self.is_selected(id) => only = Some(id),
                            Some(id) => self.select(alloc::vec![id], cx),
                            None if !several => self.select(Vec::new(), cx),
                            None => {}
                        }
                        if button == Button::Left {
                            state.action = match over {
                                Some(_) => Action::Pressed {
                                    x: p.x,
                                    y: p.y,
                                    only,
                                },
                                None => Action::Framing { x: p.x, y: p.y },
                            };
                            let held = self.places.iter().find(|p| Some(p.id) == over);
                            if let Some(place) = held.filter(|_| !several) {
                                let rect = self.rect(place, state, scale);
                                if let Some(edges) = self.edges_at(rect, p.x, p.y, scale) {
                                    let (id, x, y) = (place.id, p.x, p.y);
                                    state.action = Action::Resizing { id, edges, x, y };
                                }
                            }
                            if clicks == 2
                                && let (Some(id), Some(on_activate)) = (over, &self.on_activate)
                            {
                                state.action = Action::None;
                                cx.emit(on_activate(id));
                            }
                        }
                        cx.handled();
                    }
                    PointerAction::Up(_) => {
                        match state.action {
                            Action::Pressed { only: Some(id), .. } if self.selected.len() > 1 => {
                                self.select(alloc::vec![id], cx);
                            }
                            Action::Moving { .. } => {
                                let (dx, dy) = self.shift(state, scale);
                                self.move_tiles(&self.selected, dx, dy, cx);
                            }
                            Action::Resizing { id, edges, x, y } => {
                                let place = self.places.iter().find(|p| p.id == id);
                                if let Some(place) = place {
                                    let by = Self::dragged(state, x, y, scale);
                                    let bounds = self.resized(place, edges, by);
                                    self.emit_resize(alloc::vec![bounds], cx);
                                }
                                cx.relayout();
                            }
                            Action::Framing { x, y } => {
                                let frame = frame((x, y), (p.x, p.y));
                                if frame.w > cx.px(SLACK) || frame.h > cx.px(SLACK) {
                                    let inside = self
                                        .places
                                        .iter()
                                        .filter(|t| self.rect(t, state, scale).intersects(&frame));
                                    let mut ids: Vec<u64> = inside.map(|t| t.id).collect();
                                    if p.modifiers.control || p.modifiers.shift {
                                        let kept =
                                            self.selected.iter().filter(|s| !ids.contains(s));
                                        let kept: Vec<u64> = kept.copied().collect();
                                        ids.extend(kept);
                                    }
                                    self.select(ids, cx);
                                }
                            }
                            _ => {}
                        }
                        state.action = Action::None;
                        self.arrange(state, children, cx);
                    }
                    PointerAction::Wheel(dx, dy) => {
                        if self.pan_by(state, dx, dy, cx) {
                            self.arrange(state, children, cx);
                            cx.handled();
                        }
                    }
                    PointerAction::Down(..) => {}
                }
            }
            _ => {}
        }
        let pan = (scale.logical(state.pan.0), scale.logical(state.pan.1));
        if pan != state.told
            && let Some(on_view) = &self.on_view
        {
            state.told = pan;
            cx.emit(on_view(pan));
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn clips(&self) -> bool {
        true
    }

    fn menu_anchor(&self, state: &FieldState) -> Option<Rect> {
        let current = state.current?;
        let place = self.places.iter().find(|p| p.id == current)?;
        Some(self.rect(place, state, state.scale))
    }

    fn focus(&self, _: &FieldState) -> Focus {
        if self.on_select.is_some() {
            Focus::Own
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &FieldState) -> Option<Semantics> {
        let labels: Vec<&str> = self.places.iter().map(|p| p.label.as_str()).collect();
        let label = if self.label.is_empty() {
            labels.join(" | ")
        } else {
            self.label.clone()
        };
        let value = alloc::format!("{}/{}", self.selected.len(), self.places.len());
        Some(Semantics::new(Role::Field, label).value(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_straight_or_diagonal() {
        for horizontal in [true, false] {
            for (a, b) in (-9..9).flat_map(|a| (-9..9).map(move |b| (a * 11, b * 7))) {
                let points = route((3, 5), (3 + a, 5 + b), horizontal, 12);
                assert_eq!(points[0], (3.0, 5.0));
                assert_eq!(*points.last().unwrap(), ((3 + a) as f32, (5 + b) as f32));
                for pair in points.windows(2) {
                    let (dx, dy) = ((pair[1].0 - pair[0].0).abs(), (pair[1].1 - pair[0].1).abs());
                    assert!(dx == 0.0 || dy == 0.0 || dx == dy, "{points:?}");
                }
            }
        }
    }

    #[test]
    fn lines_go_around_other_tiles() {
        let measures = Measures {
            mark: 4,
            stub: 12,
            margin: 14,
            corner: 10,
            enough: 48,
        };
        let tile = |x, y| Rect::new(x, y, 100, 40);
        let free = |way: &Way, others: &[Rect]| {
            let mut pairs = way.points.windows(2);
            pairs.all(|pair| {
                let (dx, dy) = ((pair[1].0 - pair[0].0).abs(), (pair[1].1 - pair[0].1).abs());
                assert!(dx == 0.0 || dy == 0.0 || dx == dy, "{way:?}");
                !others.iter().any(|other| cuts(pair[0], pair[1], *other))
            })
        };
        // Three below each other: beside the one in the middle.
        let middle = [tile(0, 60)];
        let way = super::way(tile(0, 0), tile(0, 120), &middle, measures);
        assert!(free(&way, &middle));
        assert_eq!((way.end, way.label), ((104, 140), Label::RightOf(114, 80)));
        // Something is on the right, too.
        let both = [tile(0, 60), tile(110, 0), tile(110, 60), tile(110, 120)];
        let way = super::way(tile(0, 0), tile(0, 120), &both, measures);
        assert!(free(&way, &both));
        assert!(matches!(way.label, Label::LeftOf(..)));
        // Beside each other: below the one in the middle.
        let middle = [tile(150, 0)];
        let way = super::way(tile(0, 0), tile(300, 0), &middle, measures);
        assert!(free(&way, &middle));
        assert_eq!(way.end, (350, 44));
        // No way out: straight through.
        let way = super::way(
            tile(0, 0),
            tile(300, 0),
            &[Rect::new(-900, -900, 1800, 1800)],
            measures,
        );
        assert_eq!(way.end, (296, 20));
    }

    /// Large tiles that fill the way: the line finds the gaps.
    #[test]
    fn lines_find_a_way_between_large_tiles() {
        let measures = Measures {
            mark: 4,
            stub: 12,
            margin: 14,
            corner: 10,
            enough: 48,
        };
        let tile = |x, y| Rect::new(x, y, 240, 56);
        // Walls beside, above and below, each with a gap elsewhere.
        let others = [
            Rect::new(264, -300, 300, 500),
            Rect::new(264, 224, 300, 500),
            Rect::new(-600, -300, 840, 260),
            Rect::new(-600, 100, 840, 260),
            Rect::new(600, -40, 260, 120),
        ];
        let (a, b) = (tile(0, 0), tile(600, 400));
        let way = super::way(a, b, &others, measures);
        for pair in way.points.windows(2) {
            let (dx, dy) = ((pair[1].0 - pair[0].0).abs(), (pair[1].1 - pair[0].1).abs());
            assert!(dx == 0.0 || dy == 0.0 || dx == dy, "{way:?}");
            for other in others {
                assert!(!cuts(pair[0], pair[1], other), "{way:?} {other:?}");
            }
        }
        // Many places for the other end, at random but apart.
        for (x, y) in (-4..5).flat_map(|x| (-4..5).map(move |y| (x * 270, y * 190))) {
            let b = tile(x, y);
            let free = |r: &&Rect| !r.intersects(&b.inset(-8));
            if b.intersects(&a.inset(-8)) || !others.iter().all(|r| free(&r)) {
                continue;
            }
            let way = super::way(a, b, &others, measures);
            for pair in way.points.windows(2) {
                let hit = others.iter().any(|r| cuts(pair[0], pair[1], *r));
                assert!(!hit, "{x} {y} {way:?}");
            }
        }
    }

    #[test]
    fn names_keep_clear_of_tiles() {
        let measures = Measures {
            mark: 4,
            stub: 12,
            margin: 14,
            corner: 10,
            enough: 48,
        };
        // Tiles of different sizes, close and far, in every direction.
        let a = Rect::new(0, 0, 320, 320);
        for (x, y, w, h) in (-3..4)
            .flat_map(|x| (-3..4).map(move |y| (x * 250, y * 230)))
            .map(|(x, y)| (x, y, 240, 56))
            .chain([(344, 0, 480, 360), (0, 344, 96, 56)])
        {
            let b = Rect::new(x, y, w, h);
            if b.intersects(&a.inset(-8)) {
                continue;
            }
            let way = way(a, b, &[], measures);
            if let Some(plate) = name_plate(&way, (120, 16), 4, &[a, b]) {
                assert!(!plate.intersects(&a) && !plate.intersects(&b), "{x} {y}");
                // And the next name does not lie on it.
                let next = name_plate(&way, (120, 16), 4, &[a, b, plate]);
                assert!(next.is_none_or(|next| !next.intersects(&plate)));
            } else {
                // Only where the tiles leave no room between them.
                assert!(a.inset(-120).intersects(&b), "{x} {y}");
            }
        }
    }

    #[test]
    fn lines_leave_facing_sides() {
        let a = Rect::new(0, 0, 100, 40);
        let to = |x, y| ends(a, Rect::new(x, y, 100, 40), 48);
        assert_eq!(to(200, 300), ((100, 20), (200, 320), true));
        assert_eq!(to(20, 100), ((50, 40), (70, 100), false));
        assert_eq!(to(120, 100), ((50, 40), (170, 100), false));
        let back = ends(Rect::new(200, 0, 100, 40), a, 48);
        assert_eq!(back, ((200, 20), (100, 20), true));
    }
}
