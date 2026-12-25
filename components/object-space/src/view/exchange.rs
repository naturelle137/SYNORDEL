//! The folder of the host: files that are not objects yet.

use alloc::string::String;

use synordel_appkit::contracts::SIDE_ENDING;
use synordel_appkit::contracts::exchange::exchange::{Problem, SharedFile};
use synordel_appkit::ui::*;
use synordel_objects_ui::drag;

use super::center_width;
use crate::exchange::{Listing, can_be_imported};
use crate::place::Place;
use crate::space::{Message, ObjectSpace};
use crate::texts::Texts;

pub fn view(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let content = match &space.outside.listing {
        Listing::Loading => col![spacer(), working().label(t.exchange_loading()), spacer()]
            .padding(48)
            .element(),
        Listing::NoFolder => empty_state("remote-resource", t.exchange_missing())
            .hint(t.exchange_missing_hint())
            .element(),
        Listing::Failed => empty_state("warning", t.exchange_failed())
            .hint(t.exchange_failed_hint())
            .element(),
        Listing::Files { files, .. } if files.is_empty() => {
            empty_state("remote-resource", t.exchange_empty())
                .hint(t.exchange_empty_hint())
                .element()
        }
        Listing::Files { .. } => list(space, cx),
    };
    let shared = matches!(space.outside.listing, Listing::Files { .. });
    col![heading(space, cx)]
        .push_some(shared.then(|| outside(cx)))
        .push_some(truncated(space, cx))
        .push(content.fill().grow(1))
        .element()
}

fn heading(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let chosen = space.outside.selection.len();
    let count = space.outside.files().len() as i64;
    let importable = space.outside.importable();
    // Side files go along, they are not counted.
    let files = importable.iter().filter(|file| !is_side(&file.path));
    let counted = files.clone().count() as i64;
    let size = files.map(|file| file.size).sum();
    let import = (!importable.is_empty()).then(|| {
        let (count, size) = (counted, cx.locale.size(size));
        let label = match chosen {
            0 => t.exchange_import_all(count, size),
            _ => t.exchange_import(count, size),
        };
        button(label)
            .primary()
            .icon("import")
            .on_press(Message::Import)
    });
    let shared = matches!(space.outside.listing, Listing::Files { .. });
    let title = match chosen {
        _ if !shared => String::new(),
        0 => t.exchange_files(count),
        _ => t.selected(chosen as i64),
    };
    row![
        icon("remote-resource").size(20).two_tone(),
        text(super::place_name(space, Place::Exchange, cx.locale)).role(TextRole::Title),
        text(title).secondary().element().grow(1),
    ]
    .push_some(import)
    .gap(12)
    .padding_xy(16, 10)
    .min_height(52)
}

/// Says that nothing here is in the store.
fn outside(cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    row![
        icon("info").tone(Tone::TextSecondary),
        text(t.exchange_outside()).wrap().element().grow(1),
    ]
    .gap(8)
    .padding_xy(16, 8)
    .background(Tone::Raised)
}

fn truncated(space: &ObjectSpace, cx: &Cx) -> Option<Element<Message>> {
    let t = Texts::new(cx.locale);
    let Listing::Files {
        files,
        truncated: true,
    } = &space.outside.listing
    else {
        return None;
    };
    let line = text(t.exchange_truncated(files.len() as i64)).secondary();
    Some(row![line.wrap().element().grow(1)].padding_xy(16, 6))
}

fn note(file: &SharedFile, cx: &Cx) -> Option<&'static str> {
    let t = Texts::new(cx.locale);
    Some(match file.problem {
        Problem::Link => t.exchange_link(),
        Problem::Special => t.exchange_special(),
        Problem::Name => t.exchange_name(),
        Problem::Unreadable => t.exchange_unreadable(),
        Problem::None if !can_be_imported(file) => t.exchange_large(),
        Problem::None => return None,
    })
}

fn is_side(path: &str) -> bool {
    path.ends_with(SIDE_ENDING)
}

fn list(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let Listing::Files { files, .. } = &space.outside.listing else {
        return spacer();
    };
    let wide = center_width(space, cx) >= 600;
    let mut heads = alloc::vec![
        Column::new(t.column_name()),
        Column::new(t.column_size()).width(96).right(),
        Column::new(t.exchange_note()).width(160),
    ];
    if wide {
        heads.insert(2, Column::new(t.column_modified()).width(132));
    }
    let rows = files.clone();
    let names = files.clone();
    let cx_of_rows = *cx;
    let grips = space.drag.clone();
    let t_details = t.exchange_details();
    let list = table(heads, files.len(), move |row, column| {
        let cx = &cx_of_rows;
        let file = &rows[row.index];
        let small =
            |content: String| -> Element<Message> { text(content).secondary().tabular().into() };
        // Without the column for the time the note moves to its place.
        let content: Element<Message> = match if column >= 2 && !wide {
            column + 1
        } else {
            column
        } {
            0 => row![icon("object").two_tone(), text(file.path.as_str())]
                .gap(8)
                .fill(),
            1 => small(cx.locale.size(file.size)),
            2 => small(match file.modified {
                0 => String::from("–"),
                time => cx.locale.relative(time, cx.now),
            }),
            _ => match note(file, cx) {
                Some(note) => row![icon("warning").tone(Tone::Warning), text(note).secondary()]
                    .gap(6)
                    .into(),
                None if is_side(&file.path) => text(t_details).secondary().into(),
                None => spacer(),
            },
        };
        let index = row.index;
        let press = move |modifiers| Message::PressFile(index, modifiers);
        drag::grip(&grips, index, content, press, Message::ImportFile(index))
    })
    .label(t.place_exchange())
    .selection(&space.outside.selection)
    .multiple()
    .names(move |index| names[index].path.clone())
    .on_select(Message::SelectFiles)
    .on_activate(Message::ImportFile);
    list.element().fill().id("center")
}
