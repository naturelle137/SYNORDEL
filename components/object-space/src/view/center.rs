//! The middle: field, list, days, graph and the results of a search.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::storage::{ObjectInfo, Relation};
use synordel_appkit::ui::*;
use synordel_appkit::{glyph, kind_name, object_menu};
use synordel_objects_ui::drag::{self, Drag};
use synordel_objects_ui::places::{Places, TILE, key};
use synordel_objects_ui::search::Wanted;

use super::center_width;
use super::words::{direction, is_guess, relation_name, role_name};
use crate::act::{Call, objects};
use crate::library::{CONTAINS, CONTEXT, Library, is_container};
use crate::place::{COLUMNS, Column, Kind, Look, Place, tags};
use crate::space::{Message, ObjectSpace};
use crate::texts::Texts;

pub fn view(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let menu = menu(space, cx);
    let content = if space.is_searching() {
        results(space, cx)
    } else if space.place == Place::Tasks {
        return super::tasks::view(space, cx);
    } else if space.look() == Look::Graph && space.center.is_some() {
        graph(space, cx)
    } else if space.rows.is_empty() {
        return nothing(space, cx).context_menu(menu);
    } else {
        match space.look() {
            Look::Field | Look::Graph => field_of(space, cx),
            Look::List => list_of(space, cx),
            Look::Days => days(space, cx),
        }
    };
    content.context_menu(menu)
}

/// The menu for what is selected, or for the place.
fn menu(space: &ObjectSpace, cx: &Cx) -> impl Fn() -> Menu<Message> + 'static {
    let t = Texts::new(cx.locale);
    let locale = cx.locale;
    let selected = space.selected();
    let descriptors = space.descriptors.clone();
    move || {
        let Some(first) = selected.first() else {
            return Menu::new()
                .item(t.new_note(), Message::NewNote)
                .icon("note")
                .item(t.new_collection(), Message::NewCollection)
                .icon("collection")
                .separator()
                .item(t.undo(), Message::Undo)
                .icon("undo")
                .shortcut(Shortcut::ctrl('z'));
        };
        let ids: Vec<ObjectId> = selected.iter().map(|info| info.id).collect();
        if selected.iter().all(|info| info.recovery) {
            let recover = Call::new("object.recover", [objects(&ids)]);
            return Menu::new()
                .item(t.recover(), Message::Do(recover))
                .icon("restore")
                .separator()
                .item(t.erase_more(), Message::AskErase(ids))
                .icon("warning")
                .danger();
        }
        let several = selected.len() > 1;
        // Actions that take one object are no offer for several.
        let fitting: Vec<_> = descriptors
            .iter()
            .filter(|action| {
                !several
                    || action
                        .parameters
                        .iter()
                        .any(|p| p.name == "object" && p.many)
            })
            .cloned()
            .collect();
        object_menu(&fitting, &first.kind, locale, |action| {
            Message::Act(Rc::new(action.clone()))
        })
    }
}

/// How long ago, or how much is in it.
fn detail(info: &ObjectInfo, library: &Library, cx: &Cx) -> String {
    let t = Texts::new(cx.locale);
    if is_container(&info.kind) {
        t.objects(library.present(&info.id).count() as i64)
    } else {
        cx.locale.relative(info.modified, cx.now)
    }
}

fn tile(info: &ObjectInfo, place: (i32, i32), detail: String) -> Tile<Message> {
    let content = row![
        icon(glyph(&info.kind)).size(24).two_tone(),
        col![
            text(info.name.as_str()).role(TextRole::Label),
            text(detail).role(TextRole::Small).secondary(),
        ]
        .element()
        .grow(1),
    ]
    .gap(12)
    .padding_xy(12, 0);
    Tile::custom(key(&info.id), place, TILE, info.name.as_str(), content)
}

/// Lines between objects that are both shown, or only those of one of them.
fn lines<'a>(
    space: &'a ObjectSpace,
    shown: &'a [ObjectId],
    named: &'a [ObjectId],
    only: Option<ObjectId>,
    cx: &'a Cx,
) -> Vec<Edge> {
    let mut seen: Vec<&Relation> = Vec::new();
    let mut edges = Vec::new();
    for id in shown {
        let relations = space.relations.get(id);
        for relation in relations.into_iter().flat_map(|relations| relations.iter()) {
            let (from, to) = direction(relation);
            let both = shown.contains(&from) && shown.contains(&to);
            let both = both && only.is_none_or(|only| from == only || to == only);
            if !both || seen.contains(&relation) {
                continue;
            }
            seen.push(relation);
            let mut edge = Edge::new(key(&from), key(&to));
            if is_guess(relation) {
                edge = edge.tone(Tone::LineStrong);
            }
            // The words only where somebody looks.
            if let Some(from) = named.iter().find(|id| [from, to].contains(id)) {
                edge = edge.label(relation_name(relation, *from, cx.locale));
            }
            edges.push(edge);
        }
    }
    edges
}

/// Which of these objects leads to which.
pub(crate) fn links(space: &ObjectSpace, shown: &[ObjectId]) -> Vec<(ObjectId, ObjectId)> {
    let mut links = Vec::new();
    for id in shown {
        let relations = space.relations.get(id);
        for relation in relations.into_iter().flat_map(|relations| relations.iter()) {
            let link = direction(relation);
            let both = shown.contains(&link.0) && shown.contains(&link.1);
            if both && !links.contains(&link) {
                links.push(link);
            }
        }
    }
    links
}

/// Tiles a field shows at most. Nobody finds anything among more, and every
/// one of them is laid out all the time.
pub(crate) const MOST_TILES: usize = 300;

fn field_of(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let library = space.library.clone().unwrap_or_default();
    let places = match space.place {
        Place::In(id) => library.get(&id).map(|info| space.places(info)),
        _ => None,
    };
    let rows = space.rows.iter().take(MOST_TILES);
    let ids: Vec<ObjectId> = rows.map(|info| info.id).collect();
    let places = places.unwrap_or_else(Places::default);
    let places = places.arranged(&ids, &links(space, &ids), center_width(space, cx));
    let tiles = space
        .rows
        .iter()
        .zip(places)
        .map(|(info, place)| tile(info, place, detail(info, &library, cx)));
    let selected: Vec<ObjectId> = space.selected().iter().map(|info| info.id).collect();
    let chosen: Vec<u64> = selected.iter().map(key).collect();
    let field = field(tiles.collect::<Vec<_>>())
        .edges(lines(space, &ids, &selected, None, cx))
        .selected(&chosen)
        .label(t.look_field())
        .on_select(Message::Tiles)
        .on_move(Message::Moved)
        .on_activate(open_tile(space))
        .fill()
        .id("center");
    let all = space.rows.len();
    if all <= MOST_TILES {
        return field;
    }
    let sentence = t.arrange_part(MOST_TILES as i64, all as i64);
    col![field.grow(1), foot(sentence)].element().fill()
}

/// A remark below a view.
fn foot(sentence: impl Into<String>) -> Element<Message> {
    row![
        icon("info").tone(Tone::TextSecondary),
        text(sentence).role(TextRole::Small).secondary().wrap(),
    ]
    .gap(8)
    .padding_xy(16, 8)
}

/// Opens the object of a tile.
fn open_tile(space: &ObjectSpace) -> impl Fn(u64) -> Message + 'static {
    let library = space.library.clone().unwrap_or_default();
    move |tile| {
        let mut all = library.objects.keys();
        let found = all.find(|id| key(id) == tile);
        found.map_or(Message::Connections, |id| Message::Open(*id))
    }
}

/// Makes a row something to drag onto a collection.
fn row_grip(drag: &Drag, index: usize, content: Element<Message>) -> Element<Message> {
    let press = move |modifiers| Message::Press(index, modifiers);
    drag::grip(drag, index, content, press, Message::OpenIndex(index))
}

fn list_of(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let width = center_width(space, cx);
    // Columns leave from the right when there is no room.
    let shown: Vec<Column> = COLUMNS
        .into_iter()
        .filter(|column| match column {
            Column::Name | Column::Modified => true,
            Column::Kind => width >= 480,
            Column::Size => width >= 580,
            Column::Versions => width >= 680,
        })
        .collect();
    let heads: Vec<synordel_appkit::ui::Column> = shown
        .iter()
        .map(|column| match column {
            Column::Name => synordel_appkit::ui::Column::new(t.column_name()).sortable(),
            Column::Kind => synordel_appkit::ui::Column::new(t.column_kind())
                .width(112)
                .sortable(),
            Column::Modified => synordel_appkit::ui::Column::new(t.column_modified())
                .width(132)
                .sortable(),
            Column::Size => synordel_appkit::ui::Column::new(t.column_size())
                .width(88)
                .right()
                .sortable(),
            Column::Versions => synordel_appkit::ui::Column::new(t.column_versions())
                .width(88)
                .right()
                .sortable(),
        })
        .collect();
    let rows = space.rows.clone();
    let names = rows.clone();
    let (now, locale) = (cx.now, cx.locale);
    let sorted = shown.iter().position(|column| *column == space.sort.0);
    let columns = shown.clone();
    let grips = space.drag.clone();
    let cells = shown;
    let mut list = synordel_appkit::ui::table(heads, rows.len(), move |row, column| {
        let info = &rows[row.index];
        let small =
            |content: String| -> Element<Message> { text(content).secondary().tabular().into() };
        match cells[column] {
            Column::Name => {
                let tags = tags(info);
                let tags = (!tags.is_empty()).then(|| {
                    text(tags.join(", "))
                        .role(TextRole::Small)
                        .tone(Tone::TextSecondary)
                });
                let content = row![icon(glyph(&info.kind)).two_tone(), text(info.name.as_str()),]
                    .push_some(tags)
                    .push(spacer())
                    .gap(8)
                    .fill();
                row_grip(&grips, row.index, content)
            }
            Column::Kind => small(kind_name(&info.kind, locale).into()),
            Column::Modified => small(locale.relative(info.modified, now)),
            Column::Size if is_container(&info.kind) => small("–".into()),
            Column::Size => small(locale.size(info.size)),
            Column::Versions => small(locale.number(info.versions.into())),
        }
    })
    .label(t.look_list())
    .selection(&space.selection)
    .multiple()
    .names(move |index| names[index].name.clone())
    .on_sort(move |column, ascending| {
        let wanted = columns.get(column).copied().unwrap_or(Column::Name);
        let index = COLUMNS.iter().position(|column| *column == wanted);
        Message::Sort(index.unwrap_or(0), ascending)
    })
    .on_select(Message::Select)
    .on_activate(Message::OpenIndex);
    if let Some(sorted) = sorted {
        list = list.sorted(sorted, space.sort.1);
    }
    list.element().fill().id("center")
}

/// Everything by the day of its last change, newest first.
fn days(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let rows = space.rows.clone();
    let day = |time: i64| {
        let local = cx.locale.local(time);
        (local.year, local.month, local.day)
    };
    let today = day(cx.now);
    let yesterday = day(cx.now - 86_400_000_000_000);
    let mut labels: Vec<Option<String>> = Vec::new();
    let mut last = None;
    for info in rows.iter() {
        let this = day(info.modified);
        labels.push((last != Some(this)).then(|| {
            if this == today {
                t.day_today().into()
            } else if this == yesterday {
                t.day_yesterday().into()
            } else {
                cx.locale.date_short(info.modified)
            }
        }));
        last = Some(this);
    }
    let names = rows.clone();
    let locale = cx.locale;
    let count = rows.len();
    let drag = space.drag.clone();
    let library = space.library.clone().unwrap_or_default();
    let wide = center_width(space, cx) >= 560;
    let place = space.place;
    list(count, move |row| {
        let info = &rows[row.index];
        let label = labels[row.index].as_deref();
        let is_last = labels.get(row.index + 1).is_none_or(Option::is_some);
        let starts = label.is_some();
        // A line that joins the objects of a day.
        let mark = custom(move |cx| {
            let area = cx.area();
            let (x, y) = (area.w / 2, area.h / 2);
            let line = cx.px(1).max(1);
            let color = cx.color(Tone::LineStrong);
            if !starts {
                cx.fill(gfx::Rect::new(x, 0, line, y), color);
            }
            if !is_last {
                cx.fill(gfx::Rect::new(x, y, line, area.h - y), color);
            }
            let center = gfx::Point::new(x as f32 + 0.5, y as f32);
            let radius = cx.px(if starts { 5 } else { 3 }) as f32;
            let tone = if starts {
                Tone::Accent
            } else {
                Tone::LineStrong
            };
            cx.diamond(center, radius, cx.color(tone));
        })
        .natural_size(16, 0)
        .fill_height();
        let parents = library.parents(&info.id);
        let parents = parents
            .iter()
            .filter(|p| p.kind != CONTEXT && Place::In(p.id) != place);
        let parents: Vec<&str> = parents.map(|p| p.name.as_str()).collect();
        let inside = (wide && !parents.is_empty()).then(|| {
            text(parents.join(", "))
                .role(TextRole::Small)
                .secondary()
                .max_width(200)
        });
        let content = row![
            text(label.unwrap_or("")).role(TextRole::Label).width(104),
            mark,
            text(locale.time(info.modified))
                .role(TextRole::Small)
                .secondary()
                .tabular()
                .width(40),
            icon(glyph(&info.kind)).two_tone(),
            text(info.name.as_str()).element().grow(1),
        ]
        .push_some(inside)
        .gap(8)
        .padding_xy(16, 0)
        .fill();
        row_grip(&drag, row.index, content)
    })
    .label(t.look_days())
    .selection(&space.selection)
    .multiple()
    .names(move |index| names[index].name.clone())
    .on_select(Message::Select)
    .on_activate(Message::OpenIndex)
    .fill()
    .id("center")
}

/// One object in the middle, what it comes from above, what became of it below.
fn graph(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let library = space.library.clone().unwrap_or_default();
    let Some(center) = space.center.and_then(|id| library.get(&id)).cloned() else {
        return nothing(space, cx);
    };
    let relations = space.relations.get(&center.id);
    let empty = Rc::default();
    let relations = relations.unwrap_or(&empty);
    let mut before: Vec<(Rc<ObjectInfo>, String)> = Vec::new();
    let mut after: Vec<(Rc<ObjectInfo>, String)> = Vec::new();
    for relation in relations.iter() {
        let (from, to) = direction(relation);
        let (side, other) = match to == center.id {
            true => (&mut before, from),
            false => (&mut after, to),
        };
        let known = library.get(&other).filter(|info| !info.recovery);
        if let Some(info) = known
            && other != center.id
            && side.iter().all(|(shown, _)| shown.id != other)
        {
            let name = role_name(relation, center.id, cx.locale);
            side.push((info.clone(), name));
        }
    }
    // Rows of tiles above and below, each in the middle.
    let width = center_width(space, cx);
    let columns = ((width - 24) / (TILE.0 + 24)).max(1) as usize;
    let row_of = |index: usize, count: usize, top: i32| {
        let row = index / columns;
        let in_row = (count - row * columns).min(columns) as i32;
        let left = (width - in_row * (TILE.0 + 24) + 24) / 2;
        let x = left.max(24) + (index % columns) as i32 * (TILE.0 + 24);
        (x / 8 * 8, top + row as i32 * (TILE.1 + 24))
    };
    let rows = |count: usize| count.div_ceil(columns) as i32;
    let mut shown = Vec::from([center.id]);
    let mut tiles = Vec::new();
    // Room for a line and its bends.
    let step = |count: usize| match rows(count) {
        0 => 0,
        rows => rows * (TILE.1 + 24) + 40,
    };
    let middle_top = 24 + step(before.len());
    let after_top = middle_top + TILE.1 + 64;
    for (side, top) in [(&before, 24), (&after, after_top)] {
        for (index, (info, name)) in side.iter().enumerate() {
            tiles.push(tile(info, row_of(index, side.len(), top), name.clone()));
            shown.push(info.id);
        }
    }
    let middle = row_of(0, 1, middle_top);
    let about = detail(&center, &library, cx);
    tiles.push(tile(&center, middle, about));
    let selected: Vec<ObjectId> = space.selected().iter().map(|info| info.id).collect();
    let mut chosen: Vec<u64> = selected.iter().map(key).collect();
    if chosen.is_empty() {
        chosen.push(key(&center.id));
    }
    // Only its own relations; those among the others would hide them.
    let edges = lines(space, &shown, &[], Some(center.id), cx);
    let targets = library.clone();
    let hint = match before.is_empty() && after.is_empty() {
        true => t.graph_alone(),
        false => t.graph_hint(),
    };
    let field = field(tiles)
        .edges(edges)
        .selected(&chosen)
        .raster(false)
        .label(t.look_graph())
        .on_select(Message::Tiles)
        .on_activate(move |tile| {
            let mut all = targets.objects.keys();
            let found = all.find(|id| key(id) == tile);
            found.map_or(Message::Connections, |id| Message::Center(*id))
        })
        .fill()
        .id("center");
    col![field.grow(1), foot(hint)].element().fill()
}

fn results(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let Some(found) = space.found.clone() else {
        return col![spacer(), working().label(t.searching()), spacer()].padding(48);
    };
    if found.objects.is_empty() {
        let state = empty_state("discovery", t.found_nothing(space.query.trim()));
        let state = match space.here {
            true => state
                .hint(t.found_nothing_here())
                .action(button(t.scope_everywhere()).on_press(Message::Scope(false))),
            false => state.hint(t.found_nothing_hint()),
        };
        return state.element().fill();
    }
    let wanted = Wanted::new(&found.query);
    let library = space.library.clone().unwrap_or_default();
    let names = found.clone();
    let rows = found.clone();
    let (locale, now) = (cx.locale, cx.now);
    let drag = space.drag.clone();
    list(found.objects.len(), move |row| {
        let info = &rows.objects[row.index];
        let excerpt: Element<Message> = match rows.excerpts.get(&info.id) {
            Some(excerpt) => wanted
                .marked(excerpt)
                .max_lines(1)
                .role(TextRole::Small)
                .tone(Tone::TextSecondary)
                .max_height(16),
            None => {
                let parents = library.parents(&info.id);
                let parents: Vec<&str> = parents
                    .iter()
                    .filter(|parent| parent.kind != CONTEXT)
                    .map(|parent| parent.name.as_str())
                    .collect();
                let place = match (info.recovery, parents.is_empty()) {
                    (true, _) => t.place_recovery().into(),
                    (_, true) => kind_name(&info.kind, locale).into(),
                    (_, false) => parents.join(", "),
                };
                text(place).role(TextRole::Small).secondary().into()
            }
        };
        let content = row![
            icon(glyph(&info.kind)).size(20).two_tone(),
            col![
                wanted
                    .marked(&info.name)
                    .max_lines(1)
                    .role(TextRole::Label)
                    .max_height(18),
                excerpt,
            ]
            .gap(2)
            .element()
            .grow(1),
            text(locale.relative(info.modified, now))
                .role(TextRole::Small)
                .secondary()
                .shrink(false),
        ]
        .gap(12)
        .padding_xy(16, 0)
        .fill();
        row_grip(&drag, row.index, content)
    })
    .row_height(52)
    .lines()
    .label(t.results())
    .selection(&space.selection)
    .multiple()
    .names(move |index| names.objects[index].name.clone())
    .on_select(Message::Select)
    .on_activate(Message::OpenIndex)
    .fill()
    .id("center")
}

/// A place without objects says what to do.
fn nothing(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let note = || button(t.new_note()).icon("note").on_press(Message::NewNote);
    let state = match space.place {
        Place::Recovery => {
            empty_state("recovery", t.empty_recovery()).hint(t.empty_recovery_hint())
        }
        Place::In(_) => empty_state("collection", t.empty_collection())
            .hint(t.empty_collection_hint())
            .action(note()),
        Place::Kind(Kind::Pictures) => {
            empty_state("image", t.empty_pictures()).hint(t.empty_pictures_hint())
        }
        Place::Kind(Kind::Others | Kind::Internal) => {
            empty_state("object", t.empty_kind()).hint(t.empty_kind_hint())
        }
        _ => empty_state("object-space", t.empty_all())
            .hint(t.empty_all_hint())
            .action(note()),
    };
    state.element().fill()
}

/// Whether a relation says only where something lies.
pub(super) fn is_membership(relation: &Relation) -> bool {
    relation.kind == CONTAINS
}
