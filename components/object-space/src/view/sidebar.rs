//! Places on the left: everything, contexts, collections, kinds, Recovery.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::storage::ObjectInfo;
use synordel_appkit::glyph;
use synordel_appkit::ui::*;
use synordel_objects_ui::drag;
use synordel_objects_ui::places::key;

use super::words::{place_icon, place_name};
use crate::library::{COLLECTION, CONTEXT, Library};
use crate::place::{Kind, Place, compare_names};
use crate::space::{EXPORT_TARGET, IMPORT_TARGET, Message, ObjectSpace, RECOVERY_TARGET};
use crate::texts::Texts;

/// Collections in collections that are shown below each other.
const DEEPEST: usize = 4;

enum Entry {
    Heading(&'static str),
    Place {
        place: Place,
        name: String,
        glyph: &'static str,
        count: usize,
        depth: usize,
    },
}

fn sorted<'a>(objects: impl Iterator<Item = &'a Rc<ObjectInfo>>) -> Vec<&'a Rc<ObjectInfo>> {
    let mut sorted: Vec<_> = objects.collect();
    sorted.sort_by(|a, b| compare_names(&a.name, &b.name).then_with(|| a.id.cmp(&b.id)));
    sorted
}

fn collections(library: &Library, out: &mut Vec<Entry>, path: &mut Vec<ObjectId>, of: &ObjectInfo) {
    path.push(of.id);
    out.push(Entry::Place {
        place: Place::In(of.id),
        name: of.name.clone(),
        glyph: glyph(&of.kind),
        count: library.present(&of.id).count(),
        depth: path.len() - 1,
    });
    if path.len() < DEEPEST {
        let inner = library
            .present(&of.id)
            .filter(|info| info.kind == COLLECTION);
        for inner in sorted(inner) {
            // A collection can lie in itself, however indirectly.
            if !path.contains(&inner.id) {
                collections(library, out, path, inner);
            }
        }
    }
    path.pop();
}

fn entries(space: &ObjectSpace, cx: &Cx) -> Vec<Entry> {
    let t = Texts::new(cx.locale);
    let library = space.library.clone().unwrap_or_default();
    let place = |place: Place| Entry::Place {
        place,
        name: place_name(space, place, cx.locale),
        glyph: place_icon(place),
        count: match place {
            Place::Recent => 0,
            place => place.count(&library),
        },
        depth: 0,
    };
    let mut entries = Vec::from([place(Place::All), place(Place::Recent), place(Place::Tasks)]);
    let present = |kind: &'static str| {
        let all = library.objects.values();
        all.filter(move |info| info.kind == kind && !info.recovery)
    };
    let contexts = sorted(present(CONTEXT));
    if !contexts.is_empty() {
        entries.push(Entry::Heading(t.group_contexts()));
        for context in contexts {
            entries.push(Entry::Place {
                place: Place::In(context.id),
                name: context.name.clone(),
                glyph: glyph(CONTEXT),
                count: library.present(&context.id).count(),
                depth: 0,
            });
        }
    }
    let top = sorted(present(COLLECTION).filter(|info| {
        let parents = library.parents(&info.id);
        !parents.iter().any(|parent| parent.kind == COLLECTION)
    }));
    if !top.is_empty() {
        entries.push(Entry::Heading(t.group_collections()));
        let mut path = Vec::new();
        for collection in top {
            collections(&library, &mut entries, &mut path, collection);
        }
    }
    entries.push(Entry::Heading(t.group_kinds()));
    for kind in Kind::ALL {
        let kind_place = Place::Kind(kind);
        let always = matches!(kind, Kind::Notes | Kind::Pictures);
        if always || kind_place.count(&library) > 0 {
            entries.push(place(kind_place));
        }
    }
    entries.push(Entry::Heading(""));
    entries.push(place(Place::Recovery));
    // What is not in the store stands apart from it.
    entries.push(Entry::Heading(t.group_outside()));
    entries.push(place(Place::Exchange));
    entries
}

pub fn view(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let entries = Rc::new(entries(space, cx));
    let current = entries
        .iter()
        .position(|entry| matches!(entry, Entry::Place { place, .. } if *place == space.place));
    let selection = current.map_or_else(Selection::none, Selection::single);
    let (rows, drag) = (entries.clone(), space.drag.clone());
    let locale = cx.locale;
    let outside = space.place == Place::Exchange;
    let names = entries.clone();
    list(entries.len(), move |row| match &rows[row.index] {
        Entry::Heading(name) => row![
            text(*name)
                .role(TextRole::SmallLabel)
                .tone(Tone::TextSecondary)
        ]
        .padding_each(16, 10, 8, 0),
        Entry::Place {
            place,
            name,
            glyph,
            count,
            depth,
        } => {
            let count = (*count > 0).then(|| {
                text(locale.number(*count as i64))
                    .role(TextRole::Small)
                    .secondary()
                    .tabular()
                    .shrink(false)
            });
            let content = row![
                icon(glyph).two_tone(),
                text(name.as_str()).element().grow(1),
            ]
            .push_some(count)
            .gap(8)
            .padding_each(16 + *depth as i32 * 16, 0, 12, 0)
            .fill_height();
            match place {
                Place::In(id) => drag::target(&drag, key(id), content),
                Place::Recovery => drag::target(&drag, RECOVERY_TARGET, content),
                Place::Exchange => drag::target(&drag, EXPORT_TARGET, content),
                // Only files of the folder have a use for it.
                Place::All if outside => drag::target(&drag, IMPORT_TARGET, content),
                _ => content,
            }
        }
    })
    .row_height(30)
    .label(t.places())
    .names(move |index| match &names[index] {
        Entry::Place { name, .. } => name.to_string(),
        Entry::Heading(_) => String::new(),
    })
    .selection(&selection)
    .on_select(move |selection| {
        let index = selection.caret().unwrap_or(0).min(entries.len() - 1);
        // The arrow keys pass over headings.
        let down = current.is_none_or(|current| index >= current);
        let next = |mut index: usize| {
            loop {
                match entries.get(index) {
                    Some(Entry::Place { place, .. }) => return Message::Go(*place),
                    None => return Message::Connections,
                    Some(Entry::Heading(_)) if down => index += 1,
                    Some(Entry::Heading(_)) => index = index.wrapping_sub(1),
                }
            }
        };
        next(index)
    })
    .id("places")
    .padding_xy(0, 8)
    .background(Tone::Plane)
}
