//! Dialogs: what an action still needs, a collection or object to choose.

use alloc::rc::Rc;

use synordel_appkit::contracts::storage::ObjectInfo;
use synordel_appkit::ui::*;
use synordel_appkit::{glyph, object_row};

use crate::space::{Message, ObjectSpace, Picker, Purpose, Question};
use crate::texts::Texts;

pub fn view(space: &ObjectSpace, cx: &Cx) -> Option<Element<Message>> {
    Some(match space.question.as_ref()? {
        Question::Prompt(prompt) => prompt.view(
            cx,
            Message::Prompt,
            Message::PromptRun,
            Message::CloseQuestion,
        ),
        Question::Picker(picker) => pick(picker, cx),
    })
}

fn pick(picker: &Picker, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let gathers = matches!(picker.purpose, Purpose::Gather(_));
    let (title, place) = match gathers {
        true => (t.pick_collection(), t.pick_collection_place()),
        false => (t.pick_object(), t.pick_object_place()),
    };
    let found: Rc<alloc::vec::Vec<Rc<ObjectInfo>>> = picker.found.clone();
    let selection = picker
        .chosen
        .map_or_else(Selection::none, Selection::single);
    let new_name = picker.query.trim();
    let list: Element<Message> = if found.is_empty() {
        let sentence = match (gathers, new_name.is_empty()) {
            (true, true) => t.pick_no_collection().into(),
            (true, false) => t.pick_creates(new_name),
            (false, _) => t.pick_nothing().into(),
        };
        row![text(sentence).secondary().wrap().centered()]
            .justify(Justify::Center)
            .padding(16)
    } else {
        let rows = found.clone();
        let now = Cx { ..*cx };
        list(found.len(), move |row| {
            object_row(&rows[row.index], &now).padding_xy(12, 0)
        })
        .selection(&selection)
        .on_select(|selection| Message::PickSelect(selection.caret().unwrap_or(0)))
        .on_activate(|_| Message::PickRun)
        .into()
    };
    let field = text_field(picker.query.as_str())
        .icon("discovery")
        .label(place)
        .placeholder(place)
        .on_input(Message::PickQuery)
        .on_submit(Message::PickRun)
        .autofocus();
    let height = (cx.height - 320).clamp(96, 288);
    let kind = (!gathers).then(|| {
        text_field(picker.kind.as_str())
            .icon("relation")
            .label(t.pick_relation())
            .placeholder(t.pick_relation())
            .on_input(Message::PickKind)
            .on_submit(Message::PickRun)
    });
    let creates = gathers && found.is_empty() && !new_name.is_empty();
    let confirm = match (gathers, creates) {
        (_, true) => t.pick_create(),
        (true, _) => t.pick_gather(),
        (false, _) => t.pick_relate(),
    };
    let mut dialog = dialog(title)
        .icon(
            if gathers {
                glyph(crate::library::COLLECTION)
            } else {
                "relation"
            },
            Tone::AccentText,
        )
        .content(field)
        .content(list.height(height).border(Tone::Line));
    if let Some(kind) = kind {
        dialog = dialog.content(kind);
    }
    dialog
        .cancel(t.cancel(), Message::CloseQuestion)
        .confirm(confirm, Message::PickRun)
        .confirm_enabled(creates || picker.chosen.is_some())
        .into()
}
